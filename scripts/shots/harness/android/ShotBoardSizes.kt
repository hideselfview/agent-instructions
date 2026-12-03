package builds.shots

import androidx.compose.ui.unit.DpSize
import androidx.compose.ui.unit.dp
import org.json.JSONObject
import java.io.File

/**
 * The size of each scene's board in dp, which `builds shots` measures and writes before the capture starts:
 * `{"<board>": {"width", "height"}}`. A screen's is its frame on the canvas, a component's its preview row's cell.
 */
internal class ShotBoardSizes(
    file: File,
) {
    private val sizes = JSONObject(file.readText())

    /** The size of [board], or null for a board with no entry. */
    fun sizeOrNull(board: String): DpSize? = sizes.optJSONObject(board)?.let { DpSize(it.getDouble("width").dp, it.getDouble("height").dp) }

    /** The size of [board]; a board with no entry fails. */
    fun sizeOf(board: String): DpSize = checkNotNull(sizeOrNull(board)) { "the board sizes list none for '$board'" }
}
