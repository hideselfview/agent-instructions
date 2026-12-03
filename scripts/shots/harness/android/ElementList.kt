package builds.shots

import android.graphics.Paint
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.isSpecified
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.SemanticsConfiguration
import androidx.compose.ui.semantics.SemanticsNode
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.semantics.getOrNull
import androidx.compose.ui.state.ToggleableState
import androidx.compose.ui.text.TextLayoutResult
import androidx.compose.ui.unit.toSize
import org.json.JSONObject

/**
 * The element list a shot writes beside its PNG as `<board>@android.json`: what Compose's merged
 * semantics tree holds, in the order TalkBack reads it (see [ReadingOrder]), in dp from the shot's top-left. This is the only
 * writer; every shot goes through [of]. A merged node of several texts (a clickable row of a title, a credit and a
 * duration) is listed as the one node TalkBack reads and taps, with no label of its own, and holds one text element
 * for each visible text the unmerged tree holds, since the merged node keeps only the first text's layout. A merged
 * node of one text (a clickable menu row) is that text, drawn where the unmerged tree's text node draws it.
 */
internal object ElementList {
    private const val PLATFORM = "android"

    /** A line-break mark that a screen puts in its words, which the board has no word for. */
    private const val ZERO_WIDTH_SPACE = "\u200B"

    private const val SLACK = 0.6f
    private const val FIELD_LABEL_RISE_DP = 8f
    private const val OUTLINE_HEIGHT_DP = 56f

    /**
     * The list for the tree under [root], with each node's children in [reading] order (the root has no semantics of its own and is not listed), with the
     * [embedded] views' elements, which the tree does not hold, each placed at the bare node the tree keeps for
     * its view, or else where the reading order reaches its box: before the first element that starts lower, or
     * in its row, further right.
     */
    fun of(
        board: String,
        root: SemanticsNode,
        embedded: List<JSONObject>,
        unmerged: SemanticsNode,
        reading: ReadingOrder,
    ): JSONObject {
        val density = root.layoutInfo.density.density
        val listed = mutableListOf<Listed>()
        val frame = Rect(Offset.Zero, root.size.toSize())

        fun inReadingOrder(
            parent: SemanticsNode,
            id: Int = parent.id,
        ) = reading.childrenOf(id).let { order ->
            if (order == null) {
                parent.children
            } else {
                val (held, others) = parent.children.partition { child -> child.id !in order && embedded.any { it.sitsIn(child, density) } }
                // The bare node of an embedded view is no stop of Compose's chain and has no descendant in it, so
                // TalkBack reads the view by its box among the siblings the chain ranks, not after all of them.
                held.fold(others.sortedBy { order.indexOf(it.id).takeIf { at -> at >= 0 } ?: order.size }) { read, view ->
                    val box = view.wholeBox()
                    val at = read.indexOfFirst { it.id in order && startsAfter(it.wholeBox(), box) }
                    read.toMutableList().apply { add(if (at < 0) size else at, view) }
                }
            }
        }

        fun visit(
            node: SemanticsNode,
            parent: Listed?,
            inWindows: Boolean = false,
        ) {
            // A window drawn over the screen is listed first, on its own (below), and not again in its place.
            if (node.inWindow() != inWindows) return
            // A node with no visible part (below the screen's edge, past a scrolling area's edge or under the
            // drawn keyboard) is not listed, as the board reader leaves out such a node of a board. Its children
            // are visited: they hang from the nearest listed node above.
            val label = fieldLabel(node, unmerged)
            val here = if (hidden(node, frame)) parent else Listed(element(node, density, unmerged, label != null), parent)
            if (here != null && here !== parent) {
                // A board draws a field's label as a text of its own before the field; Compose's field holds it inside.
                label
                    ?.takeUnless { hidden(it, frame) }
                    ?.let { listed.add(Listed(element(it, density, unmerged), parent)) }
                listed.add(here)
                listLinks(node, here, unmerged, density, listed)
                // A child that asks to be read first (a negative traversal index, such as a row's leading picture) comes
                // before the merged node's own texts, as the board lists its image before the row's words.
                inReadingOrder(node).filter { it.readsFirst() }.forEach { visit(it, here, inWindows) }
                mergedTexts(node, unmerged).filterNot { hidden(it, frame) }.forEach {
                    val text = Listed(element(it, density, unmerged), here)
                    listed.add(text)
                    listLinks(it, text, unmerged, density, listed)
                }
            }
            // The list visits a node's children in reading order, the order TalkBack reads them in, not the order
            // Compose draws them in.
            inReadingOrder(node).filterNot { here != null && here !== parent && it.readsFirst() }.forEach { visit(it, here, inWindows) }
        }

        // TalkBack moves its focus into a window that opens over a screen (a menu, a sheet, a dialog), so each such
        // window's elements come before the screen's own, in the chain's order inside the window.
        fun windows(node: SemanticsNode): List<SemanticsNode> =
            if (node.inWindow()) listOf(node) else inReadingOrder(node).flatMap(::windows)
        inReadingOrder(root, ReadingOrder.HOST).flatMap(::windows).forEach { visit(it, null, inWindows = true) }
        inReadingOrder(root, ReadingOrder.HOST).forEach { visit(it, null) }
        // The tree keeps a bare, childless node where an embedded view sits. The element list puts the view's
        // elements at that node, in the view's order. When the tree has no such node, the list puts the view where
        // the reading order reaches its box.
        var from = 0
        val placed = mutableSetOf<Listed>()
        for (view in embedded) {
            val holder =
                listed
                    .filter { held -> held !in placed && holds(held.json, view) && listed.none { it.parent === held } }
                    .minByOrNull { area(it.json) }
            val here = Listed(view, null)
            val at =
                if (holder != null) {
                    var next = listed.indexOf(holder) + 1
                    while (next < listed.size && listed[next] in placed) next++
                    next
                } else {
                    (from until listed.size).firstOrNull { startsAfter(box(listed[it].json), box(view)) } ?: listed.size
                }
            listed.add(at, here)
            placed.add(here)
            from = at + 1
        }
        val elements = org.json.JSONArray()
        listed.forEach { it.json.put("parent", it.parent?.let(listed::indexOf) ?: JSONObject.NULL) }
        listed.forEach { elements.put(it.json) }
        return JSONObject()
            .put("board", board)
            .put("platform", PLATFORM)
            .put(
                "size",
                JSONObject()
                    .put("width", dp(root.size.width.toFloat(), density))
                    .put("height", dp(root.size.height.toFloat(), density)),
            ).put("scale", density.toDouble())
            .put("elements", elements)
    }

    /**
     * Whether a node that takes up room has no part of it inside the shot's [frame] and its ancestors' clips.
     * [SemanticsNode.boundsInRoot] is the box with those clips applied, so a node cut away entirely has an empty one.
     */
    private fun hidden(
        node: SemanticsNode,
        frame: Rect,
    ): Boolean {
        val box = node.wholeBox()
        return !box.isEmpty && (node.boundsInRoot.isEmpty || !box.overlaps(frame))
    }

    /** Whether the node asks to be read before the texts of the merged node that holds it. */
    private fun SemanticsNode.readsFirst(): Boolean = (config.getOrNull(SemanticsProperties.TraversalIndex) ?: 0f) < 0f

    /** An element of the tree and the one that holds it. */
    private class Listed(
        val json: JSONObject,
        val parent: Listed?,
    )

    /** Whether this embedded view's box lies inside the bare node [node], which has no words, no role and no child. */
    private fun JSONObject.sitsIn(
        node: SemanticsNode,
        density: Float,
    ): Boolean {
        if (node.children.isNotEmpty() || node.config.getOrNull(SemanticsProperties.Text) != null) return false
        val mine = box(this)
        val pixels = Rect(mine.left * density, mine.top * density, mine.right * density, mine.bottom * density)
        return node.wholeBox().holds(pixels, SLACK * density)
    }

    /** Whether [inner] lies inside this box, or reaches past it by no more than [slack]. */
    private fun Rect.holds(
        inner: Rect,
        slack: Float,
    ): Boolean =
        left - inner.left <= slack &&
            top - inner.top <= slack &&
            inner.right - right <= slack &&
            inner.bottom - bottom <= slack

    /** The box of a listed element, in dp. */
    private fun box(element: JSONObject): Rect {
        val bounds = element.getJSONObject("bounds")
        val at = Offset(bounds.getDouble("x").toFloat(), bounds.getDouble("y").toFloat())
        return Rect(at, Size(bounds.getDouble("width").toFloat(), bounds.getDouble("height").toFloat()))
    }

    /** Whether the box [other] starts lower than [view], or in its row and further right. */
    private fun startsAfter(
        other: Rect,
        view: Rect,
    ): Boolean {
        val lower = other.top - view.top
        return lower > view.height / 2 || (Math.abs(lower) <= view.height / 2 && other.left > view.left)
    }

    /** Whether [element] is a bare node (no words, no role) whose box holds [view]'s. */
    private fun holds(
        element: JSONObject,
        view: JSONObject,
    ): Boolean = element.getString("role") == "other" && element.isNull("label") && box(element).holds(box(view), SLACK)

    private fun area(element: JSONObject): Float = box(element).let { it.width * it.height }

    private fun element(
        node: SemanticsNode,
        density: Float,
        unmerged: SemanticsNode,
        hasOutlineLabel: Boolean = false,
    ): JSONObject {
        val config = node.config
        val role = config.getOrNull(SemanticsProperties.Role)
        val editable = config.getOrNull(SemanticsProperties.EditableText)
        val texts = config.getOrNull(SemanticsProperties.Text)
        val description = config.getOrNull(SemanticsProperties.ContentDescription)
        val pane = config.getOrNull(SemanticsProperties.PaneTitle)
        val merged = mergedTexts(node, unmerged)
        val ownText = texts != null && merged.isEmpty()
        val kind = kind(config, role, editable != null, ownText, description != null && node.children.isEmpty())
        val named = merged.isEmpty() || kind != "other"
        val drawn = if (kind == "text") drawnText(node, unmerged) else node
        val layout = if (kind == "text") textLayout(drawn) else null
        // The box the node draws, not the 48 dp touch target Compose grows around a smaller one: a board draws the
        // box. It is the whole box, also where it reaches past the shot's frame, as a board's box does.
        val bounds =
            when {
                layout != null -> {
                    textBox(drawn, layout)
                }

                // Material's outlined field includes the 8dp in which its visible label floats.
                // A field shorter than its outline and that rise has no floating label, such as a search field, whose
                // box is the whole pill.
                hasOutlineLabel && node.wholeBox().height >= (OUTLINE_HEIGHT_DP + FIELD_LABEL_RISE_DP) * density -> {
                    node.wholeBox().let { Rect(it.left, it.top + FIELD_LABEL_RISE_DP * density, it.right, it.bottom) }
                }

                else -> {
                    node.wholeBox()
                }
            }
        val out =
            JSONObject()
                .put("role", kind)
                .put("native", role?.toString() ?: native(editable != null, ownText, config))
                // TalkBack names a node by its content description when it has one, then by its pane title, over the text it holds. A bare
                // node of several texts has the words of its children, which the board lists one by one with no
                // element around them.
                .put(
                    "label",
                    orNull(
                        description?.joinToString(" ") ?: pane
                            ?: texts?.takeIf { named }?.joinToString(" ") { it.text.replace(ZERO_WIDTH_SPACE, "") },
                    ),
                ).put("value", orNull(value(config, editable?.text)))
                .put("bounds", boundsJson(bounds, density))
                .put("enabled", !config.contains(SemanticsProperties.Disabled))
                .put("selected", orNull(config.getOrNull(SemanticsProperties.Selected)))
        config.getOrNull(SemanticsProperties.Focused)?.let { out.put("focused", it) }
        layout?.let { out.put("text", textStyle(it)) }
        return out
    }

    /**
     * The visible text that names an editable field, from inside its node in the unmerged tree.
     * A PIN field sets a description with no visible label.
     */
    private fun fieldLabel(
        node: SemanticsNode,
        unmerged: SemanticsNode,
    ): SemanticsNode? {
        val config = node.config
        if (!config.contains(SemanticsProperties.EditableText)) return null
        val words = config.getOrNull(SemanticsProperties.Text)?.joinToString(" ") { it.text } ?: return null
        return unmergedNode(unmerged, node.id)
            .children
            .flatMap(::textsUnder)
            .firstOrNull { it.first == words }
            ?.second
    }

    /**
     * The visible texts a merged node of several texts holds, each as the unmerged tree's node of one text, in the
     * tree's order. Empty for a node of one text or none, and for a node whose unmerged texts do not read as its own.
     */
    private fun mergedTexts(
        node: SemanticsNode,
        unmerged: SemanticsNode,
    ): List<SemanticsNode> {
        val words = node.config.getOrNull(SemanticsProperties.Text)?.joinToString(" ") { it.text } ?: return emptyList()
        val parts = textsUnder(unmergedNode(unmerged, node.id))
        return if (parts.size > 1 && parts.joinToString(" ") { it.first } == words) parts.map { it.second } else emptyList()
    }

    /**
     * The node that draws the text [node] reads: [node] itself, or for a merged node of one text (a clickable row
     * of a label) the unmerged tree's text node, whose box and layout are the text's, not the row's.
     */
    private fun drawnText(
        node: SemanticsNode,
        unmerged: SemanticsNode,
    ): SemanticsNode {
        val words = node.config.getOrNull(SemanticsProperties.Text)?.joinToString(" ") { it.text } ?: return node
        val parts = textsUnder(unmergedNode(unmerged, node.id))
        return if (parts.size == 1 && parts.single().first == words) parts.single().second else node
    }

    /**
     * Adds an element of role "link" after [text] for each link span (a LinkAnnotation) of the text it lists, with the
     * span's words and its box from the text layout, as the Mac and iOS harnesses list a link of a text. The links
     * are siblings of the text, in the order of their spans.
     */
    private fun listLinks(
        node: SemanticsNode,
        text: Listed,
        unmerged: SemanticsNode,
        density: Float,
        listed: MutableList<Listed>,
    ) {
        if (text.json.getString("role") != "text") return
        val drawn = drawnText(node, unmerged)
        val layout = textLayout(drawn)
        val box = drawn.wholeBox()
        val words = layout.layoutInput.text
        for (span in words.getLinkAnnotations(0, words.length)) {
            val room = layout.getPathForRange(span.start, span.end).getBounds()
            val rows = textRows(box, layout, layout.getLineForOffset(span.start), layout.getLineForOffset(span.end - 1))
            val bounds = Rect(box.left + room.left, rows.first, box.left + room.right, rows.second)
            listed.add(Listed(link(words.substring(span.start, span.end), bounds, density), text.parent))
        }
    }

    private fun boundsJson(
        bounds: Rect,
        density: Float,
    ): JSONObject =
        JSONObject()
            .put("x", dp(bounds.left, density))
            .put("y", dp(bounds.top, density))
            .put("width", dp(bounds.width, density))
            .put("height", dp(bounds.height, density))

    private fun link(
        label: String,
        bounds: Rect,
        density: Float,
    ): JSONObject =
        JSONObject()
            .put("role", "link")
            .put("native", "Link")
            .put("label", label.replace(ZERO_WIDTH_SPACE, ""))
            .put("value", JSONObject.NULL)
            .put("bounds", boundsJson(bounds, density))
            .put("enabled", true)
            .put("selected", JSONObject.NULL)

    /**
     * A text node's box as a browser reports a text's: vertically from the first line's ascent to the last line's
     * descent, inside the line boxes whose height only spaces the lines. Compose's node box is the line boxes.
     */
    private fun textBox(
        node: SemanticsNode,
        layout: TextLayoutResult,
    ): Rect {
        val box = node.wholeBox()
        val (first, last) = textRows(box, layout, 0, layout.lineCount - 1)
        return Rect(box.left, first, box.right, last)
    }

    /** The top of [firstLine]'s ascent and the bottom of [lastLine]'s descent in a text drawn in [box]. */
    private fun textRows(
        box: Rect,
        layout: TextLayoutResult,
        firstLine: Int,
        lastLine: Int,
    ): Pair<Float, Float> {
        val fontSize = layout.layoutInput.style.fontSize
        check(fontSize.isSp) { "the text '${layout.layoutInput.text}' has the font size $fontSize, not one in sp" }
        val size = with(layout.layoutInput.density) { fontSize.toPx() }
        val metrics = Paint().apply { textSize = size }.fontMetrics
        return (box.top + layout.getLineBaseline(firstLine) + metrics.ascent) to
            (box.top + layout.getLineBaseline(lastLine) + metrics.descent)
    }

    /** The layout that [node] drew its text with. */
    private fun textLayout(node: SemanticsNode): TextLayoutResult {
        val results = mutableListOf<TextLayoutResult>()
        val read = node.config.getOrNull(SemanticsActions.GetTextLayoutResult)?.action
        check(read != null && read(results) && results.isNotEmpty()) {
            "the text node ${node.id} (${node.config.getOrNull(SemanticsProperties.Text)?.joinToString(" ")}) gives no text layout"
        }
        return results.first()
    }

    /**
     * The node's box from its position and size in the root. [SemanticsNode.boundsInRoot] clips the box to the root,
     * which cuts an element that reaches past the shot's frame.
     */
    private fun SemanticsNode.wholeBox(): Rect = if (layoutInfo.isPlaced) Rect(positionInRoot, size.toSize()) else Rect.Zero

    /** The unmerged tree's node of [id], which it holds for every node of the merged tree. */
    private fun unmergedNode(
        unmerged: SemanticsNode,
        id: Int,
    ): SemanticsNode = checkNotNull(find(unmerged, id)) { "the unmerged semantics tree has no node $id, which the merged tree has" }

    /** The node of [id] at or under [from]. */
    private fun find(
        from: SemanticsNode,
        id: Int,
    ): SemanticsNode? = if (from.id == id) from else from.children.firstNotNullOfOrNull { find(it, id) }

    /** The texts at or under [from] in the tree's order, each with the node that holds it. */
    private fun textsUnder(from: SemanticsNode): List<Pair<String, SemanticsNode>> {
        val own = from.config.getOrNull(SemanticsProperties.Text)?.joinToString(" ") { it.text }
        val held = if (own == null) emptyList() else listOf(own to from)
        return held + from.children.flatMap(::textsUnder)
    }

    /** JSON null for an absent value: [JSONObject.put] would drop the key. */
    private fun orNull(value: Any?): Any = value ?: JSONObject.NULL

    private fun kind(
        config: SemanticsConfiguration,
        role: Role?,
        editable: Boolean,
        text: Boolean,
        describedLeaf: Boolean,
    ): String =
        when {
            role == Role.Button -> {
                "button"
            }

            role == Role.Checkbox || role == Role.Switch -> {
                "toggle"
            }

            role == Role.RadioButton -> {
                "radio"
            }

            role == Role.Tab -> {
                "tab"
            }

            role == Role.Image -> {
                "image"
            }

            role == Role.DropdownList -> {
                "popup"
            }

            editable -> {
                "field"
            }

            config.contains(SemanticsProperties.ProgressBarRangeInfo) -> {
                if (config.contains(SemanticsActions.SetProgress)) "slider" else "progress"
            }

            text -> {
                "text"
            }

            // Compose gives an Image no role: a leaf that only has a content description, no words and no
            // click, is how a picture (a logo, a cover) reaches the tree.
            describedLeaf && !config.contains(SemanticsActions.OnClick) -> {
                "image"
            }

            else -> {
                "other"
            }
        }

    private fun native(
        editable: Boolean,
        text: Boolean,
        config: SemanticsConfiguration,
    ): String =
        when {
            editable -> "EditableText"
            config.contains(SemanticsProperties.ProgressBarRangeInfo) -> "ProgressBarRangeInfo"
            text -> "Text"
            else -> "Node"
        }

    private fun value(
        config: SemanticsConfiguration,
        field: CharSequence?,
    ): Any? =
        field?.toString()
            ?: when (config.getOrNull(SemanticsProperties.ToggleableState)) {
                ToggleableState.On -> "on"
                ToggleableState.Off -> "off"
                else -> null
            }

    /** The text's size in sp, weight on the 100 to 900 scale, and colour, from the layout it was drawn with. */
    private fun textStyle(layout: TextLayoutResult): JSONObject {
        val style = layout.layoutInput.style
        val out = JSONObject().put("size", style.fontSize.value.toDouble())
        style.fontWeight?.let { out.put("weight", it.weight) }
        if (style.color.isSpecified) out.put("color", hex(style.color.toArgb()))
        return out
    }
}
