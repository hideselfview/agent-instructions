import AppKit
import SwiftUI
import Testing

@testable import ShotHarness

/// The list records the box each scroll view shows its content in, which is
/// the box past which a shot draws none of it.
@MainActor
struct ScrollClipTests {
    /// A scroll view under a safe-area padding: its content scrolls through
    /// the padding, which its accessibility frame leaves out.
    private struct Card: View {
        var body: some View {
            ScrollView {
                Color.red.frame(width: 200, height: 1000)
            }
            .safeAreaPadding(24)
            .frame(width: 400, height: 300)
        }
    }

    @Test
    func recordsAPaddedScrollViewsWholeBox() throws {
        let window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 400, height: 300),
            styleMask: [.borderless],
            backing: .buffered,
            defer: false
        )
        window.contentView = NSHostingView(rootView: Card())
        window.layoutIfNeeded()
        let views = try ShotElementList.scrollViews(
            of: window,
            placedIn: window,
            subject: "card"
        )
        #expect(views.map(\.shown?.minY) == [0])
        #expect(views.map(\.shown?.height) == [300])
        #expect(views.map(\.clip) == views.map(\.shown))
    }
}
