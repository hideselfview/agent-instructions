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

// Gradle task token init script: each task that does work takes one byte from the FIFO named
// in BUILDS_TOKENS when it starts and writes it back when Gradle reports the task finished,
// whether it succeeded, failed or was skipped. A Kotlin compile takes KOTLIN_THREADS bytes,
// because the Kotlin compiler daemon is started with -XX:ActiveProcessorCount=KOTLIN_THREADS
// (below), which caps its threads at the number of tokens each compile holds. No other task
// type has a thread cap that leaves Gradle's --max-workers alone, so the others take one.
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

    // The tokens a task of this type takes.
    fun tokensFor(task: Task): Int {
        val kotlinCompile = generateSequence<Class<*>>(task.javaClass) { it.superclass }
            .any { it.name == "org.jetbrains.kotlin.gradle.tasks.KotlinCompile" }
        return if (kotlinCompile) KOTLIN_THREADS else 1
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
// count is read when the task runs, which sees every action the plugins added. The pipe is
// read when the task runs too: a run outside a job has none, and its tasks take no token.
class Acquire(private val pipe: Provider<String>, private val path: String, private val tokens: Int) : Action<Task> {
    override fun execute(t: Task) {
        val named = pipe.orNull?.takeIf { it.isNotEmpty() } ?: return
        Pool.acquire(named, path, tokens, t.actions.size - 1)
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
        tasks.configureEach { doFirst(Acquire(pipe, path, Pool.tokensFor(this))) }
    }
}
