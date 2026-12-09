import org.gradle.api.Action
import org.gradle.api.Task
import org.gradle.api.provider.Property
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
// whether it succeeded, failed or was skipped.
//
// Nothing here may refer to a top-level function or value of this script: the class that does
// would be an inner class of the script object, which Gradle can neither instantiate as a
// build service nor store in the configuration cache. The shared state is therefore in JDK
// types in the JVM's system properties, because the store run of the configuration cache
// loads this script's classes twice, and a BuildService type shared between the two
// loaders fails with a ClassCastException.
object Pool {
    private const val KEY = "builds.gradle.tokens.held"

    // System.getProperties() hands out a different object on each call (and each thread), so
    // it can neither be locked on nor read-then-written: two tasks that start together would
    // each create a set, and one of them would lose its entries. putIfAbsent is atomic.
    @Suppress("UNCHECKED_CAST")
    private fun held(): MutableSet<String> {
        val props = System.getProperties()
        props.putIfAbsent(KEY, ConcurrentHashMap.newKeySet<String>())
        return props[KEY] as MutableSet<String>
    }

    fun acquire(pipe: String, path: String, ownActions: Int) {
        if (ownActions == 0) return          // a lifecycle task does no work and takes no token
        FileInputStream(pipe).use { it.read() }   // blocks while the pipe is empty
        held().add(path)
    }

    // Idempotent: only the first call for a task writes the byte back.
    fun release(pipe: String, path: String) {
        if (held().remove(path)) {
            FileOutputStream(pipe).use { it.write(1) }
        }
    }
}

abstract class TokenListener : BuildService<TokenListener.P>, OperationCompletionListener {
    interface P : BuildServiceParameters {
        val pipe: Property<String>
    }
    override fun onFinish(event: FinishEvent) {
        if (event is TaskFinishEvent) Pool.release(parameters.pipe.get(), event.descriptor.taskPath)
    }
}

// Added as each task's first action, so the task's own actions are the ones after it. The
// count is read when the task runs, which sees every action the plugins added.
class Acquire(private val pipe: String, private val path: String) : Action<Task> {
    override fun execute(t: Task) = Pool.acquire(pipe, path, t.actions.size - 1)
}

interface Reg { @get:Inject val registry: BuildEventsListenerRegistry }

val pipePath: String? = System.getenv("BUILDS_TOKENS")?.takeIf { it.isNotEmpty() }
if (pipePath != null) {
    gradle.rootProject {
        val svc = gradle.sharedServices.registerIfAbsent("builds-tokens", TokenListener::class.java) {
            parameters.pipe.set(pipePath)
        }
        objects.newInstance(Reg::class.java).registry.onTaskCompletion(svc)
        allprojects {
            tasks.configureEach { doFirst(Acquire(pipePath, path)) }
        }
    }
}
