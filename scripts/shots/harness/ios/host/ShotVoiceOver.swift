import UIKit

/// What VoiceOver reaches in a window, read from the app's own accessibility
/// tree. XCUITest's snapshot lists every view the app draws, those the app
/// hides from VoiceOver (`accessibilityHidden`) among them, with the same
/// attributes as the rest, so the host app, which knows, tells the UI test
/// what VoiceOver reaches (`ShotLaunch.ready(_:)`). An app's tests that run
/// inside the app compile this file too, to find what VoiceOver reaches.
@MainActor
enum ShotVoiceOver {
    /// The frames on the screen of the elements VoiceOver reaches in
    /// `window`, in its reading order.
    static func frames(in window: UIWindow) -> [CGRect] {
        reached(below: window).map(\.accessibilityFrame)
    }

    /// The elements VoiceOver reaches at `object`, in its reading order:
    /// none when the object is hidden from it, the object itself when it is
    /// an element, and otherwise those of what it contains. XCUITest leaves
    /// the screen under an alert out of its tree itself, so the walk need
    /// not.
    static func reached(below object: NSObject) -> [NSObject] {
        if object.accessibilityElementsHidden { return [] }
        if let view = object as? UIView, view.isHidden || view.alpha == 0 {
            return []
        }
        if object.isAccessibilityElement { return [object] }
        return contents(of: object).flatMap(reached(below:))
    }

    /// What `object` contains for VoiceOver: the elements it lists as an
    /// accessibility container, or else a view's subviews. An empty list
    /// counts as none, since the views that present a sheet list an empty
    /// one though VoiceOver reaches the sheet's contents.
    private static func contents(of object: NSObject) -> [NSObject] {
        if let elements = object.accessibilityElements, !elements.isEmpty {
            return elements.compactMap { $0 as? NSObject }
        }
        let count = object.accessibilityElementCount()
        if count != NSNotFound, count > 0 {
            return (0..<count)
                .compactMap {
                    object.accessibilityElement(at: $0) as? NSObject
                }
        }
        return (object as? UIView)?.subviews ?? []
    }
}
