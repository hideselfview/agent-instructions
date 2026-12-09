import org.gradle.api.Action
import org.gradle.api.Task
import org.gradle.api.provider.Property
import org.gradle.api.provider.Provider
import org.gradle.api.services.BuildService
import org.gradle.api.services.BuildServiceParameters
import org.gradle.build.event.BuildEventsListenerRegistry
import org.gradle.tooling.events.FinishEvent
import org.gradle.tooling.events.OperationCompletionListener
import org.gradle.tooling.events.task.TaskFinishEvent
import java.io.File
import java.io.FileInputStream
import java.io.FileOutputStream
import java.util.concurrent.ConcurrentHashMap
import javax.inject.Inject

// Gradle task token init script: each task that does work takes bytes from the FIFO named in
// BUILDS_TOKENS when it starts, one for each thread it runs at once, and writes them back when
// Gradle reports the task finished, whether it succeeded, failed or was skipped.
//   - A Kotlin compile takes KOTLIN_THREADS, because the Kotlin compiler daemon is started with
//     -XX:ActiveProcessorCount=KOTLIN_THREADS (below), which caps its threads at that number.
//   - The Android Gradle plugin (AGP) sets no task's thread count: it runs D8 on the calling
//     thread, and a dex build runs one Gradle worker for each bucket of its classes (its
//     numberOfBuckets, AGP's android.dexingNumberOfBuckets, by default half the processors), so
//     it takes one byte for each bucket.
//   - A dex merge runs one Gradle worker for each bucket too, but most of its buckets are
//     empty, and a merge in one bucket runs D8 on a ForkJoinPool of every processor, which no
//     setting caps. Resource merging compiles with AGP's aapt2 pool, which the whole build
//     shares. In bae's app (AGP 8.7.3, 14 processors) a dex merge used at most 3.4 cores and
//     resource merging at most 2.9 in any second, so they take DEX_MERGE_THREADS and
//     RESOURCE_MERGE_THREADS.
//   - Every other task takes one.
// No task takes more than half of Gradle's --max-workers, which builds sets to the host's
// tokens: a task that asked for every token would wait forever for the ones that its own job's
// other processes hold, such as the one `builds run` holds for its command.
//
// Nothing here may refer to a top-level function or value of this script: the class that does
// would be an inner class of the script object, which Gradle can neither instantiate as a
// build service nor store in the configuration cache. The shared state is therefore in JDK
// types in the JVM's system properties, because the store run of the configuration cache
// loads this script's classes twice, and a BuildService type shared between the two
// loaders fails with a ClassCastException.
object Pool {
    private const val KEY = "builds.gradle.tokens.held"
    const val KOTLIN_THREADS = 4
    const val DEX_MERGE_THREADS = 4
    const val RESOURCE_MERGE_THREADS = 3

    // Whether <task>'s class, or a class it extends (Gradle decorates task classes), is <name>.
    private fun isA(task: Task, name: String) =
        generateSequence<Class<*>>(task.javaClass) { it.superclass }.any { it.name == name }

    // The buckets a dex build dexes at once, one Gradle worker each.
    private fun buckets(task: Task): Int =
        (task.javaClass.getMethod("getNumberOfBuckets").invoke(task) as Provider<*>).get() as Int

    // The tokens <task> takes as it starts, given Gradle's --max-workers <workers>.
    fun tokensFor(task: Task, workers: Int): Int {
        val threads = when {
            isA(task, "org.jetbrains.kotlin.gradle.tasks.KotlinCompile") -> KOTLIN_THREADS
            isA(task, "com.android.build.gradle.internal.tasks.DexArchiveBuilderTask") -> buckets(task)
            isA(task, "com.android.build.gradle.internal.tasks.DexMergingTask") -> DEX_MERGE_THREADS
            isA(task, "com.android.build.gradle.tasks.MergeResources") -> RESOURCE_MERGE_THREADS
            else -> 1
        }
        return threads.coerceIn(1, maxOf(1, workers / 2))
    }

    // Two tasks that each hold some of the bytes they need and wait for more could wait on
    // each other forever, so the tasks that take several bytes take them one task at a time.
    // Tasks that take one byte hold nothing while they wait, and never wait on this lock.
    private val several = Any()

    // System.getProperties() hands out a different object on each call (and each thread), so
    // it can neither be locked on nor read-then-written: two tasks that start together would
    // each create a set, and one of them would lose its entries. putIfAbsent is atomic.
    @Suppress("UNCHECKED_CAST")
    private fun held(): MutableMap<String, Int> {
        val props = System.getProperties()
        props.putIfAbsent(KEY, ConcurrentHashMap<String, Int>())
        return props[KEY] as MutableMap<String, Int>
    }

    private fun take(pipe: String, count: Int) {
        // blocks while the pipe is empty
        FileInputStream(pipe).use { input -> repeat(count) { input.read() } }
    }

    fun acquire(pipe: String, path: String, tokens: Int, ownActions: Int) {
        if (ownActions == 0) return          // a lifecycle task does no work and takes no token
        if (tokens == 1) take(pipe, 1) else synchronized(several) { take(pipe, tokens) }
        held()[path] = tokens
    }

    // Idempotent: only the first call for a task writes its bytes back.
    fun release(pipe: String, path: String) {
        val tokens = held().remove(path) ?: return
        FileOutputStream(pipe).use { out -> repeat(tokens) { out.write(1) } }
    }
}

abstract class TokenListener : BuildService<TokenListener.P>, OperationCompletionListener {
    interface P : BuildServiceParameters {
        val pipe: Property<String>
    }
    override fun onFinish(event: FinishEvent) {
        val pipe = parameters.pipe.orNull?.takeIf { it.isNotEmpty() } ?: return
        if (event is TaskFinishEvent) Pool.release(pipe, event.descriptor.taskPath)
    }
}

// Added as each task's first action, so the task's own actions are the ones after it. The
// actions and the tokens are counted when the task runs, which sees every action the plugins
// added and the buckets AGP set. The pipe is
// read when the task runs too: a run outside a job has none, and its tasks take no token.
class Acquire(private val pipe: Provider<String>, private val path: String, private val workers: Int) : Action<Task> {
    override fun execute(t: Task) {
        val named = pipe.orNull?.takeIf { it.isNotEmpty() } ?: return
        Pool.acquire(named, path, Pool.tokensFor(t, workers), t.actions.size - 1)
    }
}

interface Reg { @get:Inject val registry: BuildEventsListenerRegistry }

// The job's pipe is a value of the run, not of the build's configuration: each job has a pipe of
// its own, and a configuration that read it would be calculated again for every job. So every
// run, in a job or not, configures the same actions and service, and they read BUILDS_TOKENS
// only while tasks run, which keeps it out of the configuration cache's inputs and gives the
// tasks of runs in and out of jobs the same build cache keys.
gradle.rootProject {
    val pipe = providers.environmentVariable("BUILDS_TOKENS")
    val svc = gradle.sharedServices.registerIfAbsent("builds-tokens", TokenListener::class.java) {
        parameters.pipe.set(pipe)
    }
    objects.newInstance(Reg::class.java).registry.onTaskCompletion(svc)
    allprojects {
        // The Kotlin compiler daemon, which compiles in its own JVM, gets the JVM arguments
        // it would have got (kotlin.daemon.jvmargs, else org.gradle.jvmargs) and a cap on
        // the processors its threads see, which is the tokens each Kotlin compile holds.
        val base = (findProperty("kotlin.daemon.jvmargs") ?: findProperty("org.gradle.jvmargs") ?: "").toString()
        extra["kotlin.daemon.jvmargs"] = "$base -XX:ActiveProcessorCount=${Pool.KOTLIN_THREADS}".trim()
        val workers = gradle.startParameter.maxWorkerCount
        tasks.configureEach { doFirst(Acquire(pipe, path, workers)) }
    }
}
