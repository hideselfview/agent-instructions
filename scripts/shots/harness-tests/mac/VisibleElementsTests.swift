import CoreGraphics
import Testing

@testable import ShotHarness

/// The shots list only what a person can see: a row scrolled out of its
/// scroll area, or beyond the window's content, is left out.
struct VisibleElementsTests {
    private func labels(_ tree: AccessibilityTree) -> [String?] {
        tree.nodes.map(\.description)
    }

    @Test
    func leavesOutARowBelowTheWindow() throws {
        let tree = AccessibilityTree(nodes: [
            .fixture(role: "AXButton", description: "inside", y: 100),
            .fixture(role: "AXButton", description: "below", y: 450),
            .fixture(role: "AXButton", description: "straddling", y: 410),
        ])
        let shown = try tree.leavingOutWhatIsNotVisible(
            windowSize: CGSize(width: 400, height: 420),
            scrollViews: [],
            subject: "rows"
        )
        #expect(labels(shown) == ["inside", "straddling"])
    }

    @Test
    func leavesOutARowScrolledOutOfItsScrollArea() throws {
        func button(
            _ label: String,
            y: Double,
            parent: Int?
        ) -> AccessibilityTree.Node {
            .fixture(
                role: "AXButton",
                description: label,
                y: y,
                parent: parent
            )
        }
        let tree = AccessibilityTree(nodes: [
            .fixture(
                role: "AXScrollArea",
                description: "pane",
                width: 400,
                height: 200
            ),
            button("in view", y: 50, parent: 0),
            button("scrolled out", y: 250, parent: 0),
            button("its child", y: 255, parent: 2),
            button("outside the pane", y: 300, parent: nil),
        ])
        let shown = try tree.leavingOutWhatIsNotVisible(
            windowSize: CGSize(width: 400, height: 600),
            scrollViews: [
                .init(
                    frame: CGRect(x: 0, y: 0, width: 400, height: 200),
                    clip: CGRect(x: 0, y: 0, width: 400, height: 200),
                    shown: CGRect(x: 0, y: 0, width: 400, height: 200)
                )
            ],
            subject: "rows"
        )
        #expect(labels(shown) == ["pane", "in view", "outside the pane"])
        #expect(shown.nodes[1].parent == 0)
    }

    /// A scroll area's rows show through its scroll view's clip box, which
    /// holds its frame and the padding around it.
    @Test
    func keepsARowItsScrollViewsClipShowsPastItsFrame() throws {
        let tree = AccessibilityTree(nodes: [
            .fixture(
                role: "AXScrollArea",
                description: "pane",
                y: 24,
                width: 400,
                height: 200
            ),
            .fixture(
                role: "AXButton",
                description: "in the padding",
                y: 230,
                parent: 0
            ),
            .fixture(
                role: "AXButton",
                description: "past the clip",
                y: 250,
                parent: 0
            ),
        ])
        let shown = try tree.leavingOutWhatIsNotVisible(
            windowSize: CGSize(width: 400, height: 600),
            scrollViews: [
                .init(
                    frame: CGRect(x: 0, y: 24, width: 400, height: 200),
                    clip: CGRect(x: 0, y: 0, width: 400, height: 248),
                    shown: CGRect(x: 0, y: 0, width: 400, height: 248)
                )
            ],
            subject: "rows"
        )
        #expect(labels(shown) == ["pane", "in the padding"])
    }

    /// A scroll area that no scroll view draws fails the list, which cannot
    /// say which of its rows show.
    @Test
    func failsOnAScrollAreaNoScrollViewDraws() {
        let tree = AccessibilityTree(nodes: [
            .fixture(role: "AXScrollArea", description: "pane", height: 200)
        ])
        #expect(throws: AccessibilityTree.ReadError.self) {
            try tree.leavingOutWhatIsNotVisible(
                windowSize: CGSize(width: 400, height: 600),
                scrollViews: [],
                subject: "rows"
            )
        }
    }
}
