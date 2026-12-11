package builds.shots

import androidx.compose.ui.unit.DpSize
import androidx.compose.ui.unit.dp

/**
 * The size of each scene's board in dp, which `builds shots` measures before the capture starts and passes in
 * `BUILDS_SHOTS_BOARD_SIZES`, as `<board>@<width>x<height>` entries joined by `;`. A screen's is its frame on the
 * canvas, a component's its preview row's cell.
 */
internal class ShotBoardSizes(
    entries: String,
) {
    private val sizes: Map<String, DpSize> =
        entries.split(';').filter { it.isNotEmpty() }.associate { entry ->
            val (board, size) = entry.split('@')
            val (width, height) = size.split('x')
            board to DpSize(width.toDouble().dp, height.toDouble().dp)
        }

    /** The size of [board], or null for a board with no entry. */
    fun sizeOrNull(board: String): DpSize? = sizes[board]

    /** The size of [board]; a board with no entry fails. */
    fun sizeOf(board: String): DpSize = checkNotNull(sizeOrNull(board)) { "the board sizes list none for '$board'" }
}
