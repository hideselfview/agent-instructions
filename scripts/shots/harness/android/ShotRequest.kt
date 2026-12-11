package builds.shots

import java.io.File

/**
 * What `builds shots take` asks a capture for, in the environment of the app's shots test (`builds help`, SHOTS):
 * the `BUILDS_SHOTS_*` variables, and the folder Bazel keeps a test's own outputs in.
 */
internal object ShotRequest {
    /** The folder each shot is written to; null in a test run that takes no shots, which names no board sizes. */
    val directory: File?
        get() =
            if (System.getenv("BUILDS_SHOTS_BOARD_SIZES") == null) {
                null
            } else {
                File(checkNotNull(variable("TEST_UNDECLARED_OUTPUTS_DIR")) { "TEST_UNDECLARED_OUTPUTS_DIR names no folder" })
            }

    /** Whether [board] is in the run's selection, the entries of `BUILDS_SHOTS_SELECT`, joined by `:`. */
    fun selects(board: String): Boolean = isSelected(board, variable("BUILDS_SHOTS_SELECT"))

    /** The boards' sizes ([ShotBoardSizes]). */
    val boardSizes: String
        get() = checkNotNull(System.getenv("BUILDS_SHOTS_BOARD_SIZES")) { "BUILDS_SHOTS_BOARD_SIZES is unset" }

    private fun variable(name: String): String? = System.getenv(name)?.takeIf { it.isNotEmpty() }
}

/**
 * Whether [board] is in the run: every board when [select] is absent, else those an entry picks. An entry `=<name>`
 * picks the board of that name alone, and any other entry each board whose name it starts, and the board whose name
 * it is with a trailing dot (`android.welcome.` picks `android.welcome`).
 */
internal fun isSelected(
    board: String,
    select: String?,
): Boolean =
    select.isNullOrEmpty() ||
        select.split(':').any {
            if (it.startsWith('=')) {
                board == it.drop(1)
            } else {
                board.startsWith(it) || (it.endsWith('.') && board == it.dropLast(1))
            }
        }
