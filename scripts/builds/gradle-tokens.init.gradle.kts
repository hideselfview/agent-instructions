import org.gradle.api.Action
import org.gradle.api.Task
import org.gradle.api.provider.Provider
import org.gradle.api.services.BuildService
import org.gradle.api.services.BuildServiceParameters
import org.gradle.build.event.BuildEventsListenerRegistry
import org.gradle.tooling.events.FinishEvent
import org.gradle.tooling.events.OperationCompletionListener
import org.gradle.tooling.events.task.TaskFinishEvent
import java.util.concurrent.ConcurrentHashMap
import javax.inject.Inject

// Gradle task token init script: each task that does work takes core tokens of the job whose FIFO
// is named in BUILDS_TOKENS when it starts, one for each thread it runs at once, and gives them
// back when Gradle reports the task finished, whether it succeeded, failed or was skipped. The
// task's tokens are one request of a `builds token --count N` process, which the pool grants all
// at once, and which holds them until its input closes: the task's finish closes it, and so does
// the end of the Gradle daemon, however it ends, so a killed daemon keeps no token.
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
// tokens: a request waits until all of its tokens are free at once, and no younger request gets
// a token meanwhile, so a task that asked for every token would hold the whole host idle while
// it waits.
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

    // System.getProperties() hands out a different object on each call (and each thread), so
    // it can neither be locked on nor read-then-written: two tasks that start together would
    // each create a set, and one of them would lose its entries. putIfAbsent is atomic.
    @Suppress("UNCHECKED_CAST")
    private fun held(): MutableMap<String, Process> {
        val props = System.getProperties()
        props.putIfAbsent(KEY, ConcurrentHashMap<String, Process>())
        return props[KEY] as MutableMap<String, Process>
    }

    // Starts `builds token --count <count>` for the job whose FIFO is <pipe>, borrowing first
    // from <lender> (BUILDS_TOKEN_LENDER), and returns it once it holds the tokens: its command
    // says so on a line, then waits for its input to close. The daemon's own environment may be
    // another build's, so the process gets this build's values.
    private fun take(pipe: String, lender: String?, count: Int): Process {
        val builds = System.getProperty("user.home") + "/.local/bin/builds"
        val start = ProcessBuilder(
            builds, "token", "--count", count.toString(), "--",
            "sh", "-c", "echo held; exec cat >/dev/null",
        ).redirectError(ProcessBuilder.Redirect.INHERIT)
        start.environment()["BUILDS_TOKENS"] = pipe
        start.environment().remove("BUILDS_TOKEN_LENDER")
        if (!lender.isNullOrEmpty()) start.environment()["BUILDS_TOKEN_LENDER"] = lender
        val process = start.start()
        val said = process.inputStream.bufferedReader().readLine()
        if (said != "held") {
            process.destroy()
            throw IllegalStateException(
                "builds token did not take $count core tokens of $pipe: it exited with ${process.waitFor()}"
            )
        }
        return process
    }

    fun acquire(pipe: String, lender: String?, path: String, tokens: Int, ownActions: Int) {
        if (ownActions == 0) return          // a lifecycle task does no work and takes no token
        held()[path] = take(pipe, lender, tokens)
    }

    // Idempotent: only the first call for a task gives its tokens back.
    fun release(path: String) {
        val holder = held().remove(path) ?: return
        holder.outputStream.close()
        holder.waitFor()
    }
}

abstract class TokenListener : BuildService<BuildServiceParameters.None>, OperationCompletionListener {
    override fun onFinish(event: FinishEvent) {
        if (event is TaskFinishEvent) Pool.release(event.descriptor.taskPath)
    }
}

// Added as each task's first action, so the task's own actions are the ones after it. The
// actions and the tokens are counted when the task runs, which sees every action the plugins
// added and the buckets AGP set. The pipe is
// read when the task runs too: a run outside a job has none, and its tasks take no token.
class Acquire(
    private val pipe: Provider<String>,
    private val lender: Provider<String>,
    private val path: String,
    private val workers: Int,
) : Action<Task> {
    override fun execute(t: Task) {
        val named = pipe.orNull?.takeIf { it.isNotEmpty() } ?: return
        Pool.acquire(named, lender.orNull, path, Pool.tokensFor(t, workers), t.actions.size - 1)
    }
}

interface Reg { @get:Inject val registry: BuildEventsListenerRegistry }

// The job's pipe and lender are values of the run, not of the build's configuration: each job has
// a pipe of its own, and a configuration that read it would be calculated again for every job.
// So every run, in a job or not, configures the same actions and service, and they read
// BUILDS_TOKENS and BUILDS_TOKEN_LENDER only while tasks run, which keeps them out of the
// configuration cache's inputs and gives the tasks of runs in and out of jobs the same build
// cache keys.
gradle.rootProject {
    val pipe = providers.environmentVariable("BUILDS_TOKENS")
    val lender = providers.environmentVariable("BUILDS_TOKEN_LENDER")
    val svc = gradle.sharedServices.registerIfAbsent("builds-tokens", TokenListener::class.java) {}
    objects.newInstance(Reg::class.java).registry.onTaskCompletion(svc)
    allprojects {
        // The Kotlin compiler daemon, which compiles in its own JVM, gets the JVM arguments
        // it would have got (kotlin.daemon.jvmargs, else org.gradle.jvmargs) and a cap on
        // the processors its threads see, which is the tokens each Kotlin compile holds.
        val base = (findProperty("kotlin.daemon.jvmargs") ?: findProperty("org.gradle.jvmargs") ?: "").toString()
        extra["kotlin.daemon.jvmargs"] = "$base -XX:ActiveProcessorCount=${Pool.KOTLIN_THREADS}".trim()
        val workers = gradle.startParameter.maxWorkerCount
        tasks.configureEach { doFirst(Acquire(pipe, lender, path, workers)) }
    }
}
