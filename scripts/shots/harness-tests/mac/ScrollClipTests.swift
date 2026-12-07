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
        let clips = try ShotElementList.scrollClips(of: window, subject: "card")
        #expect(clips.map(\.y) == [0])
        #expect(clips.map(\.height) == [300])
    }
}
