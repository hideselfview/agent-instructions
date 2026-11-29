import UIKit

/// What VoiceOver reaches in a window of the shots host app, read from the
/// app's own accessibility tree. XCUITest's snapshot lists every view the
/// app draws, those the app hides from VoiceOver (`accessibilityHidden`)
/// among them, with the same attributes as the rest, so the host app, which
/// knows, tells the UI test what VoiceOver reaches (`ShotLaunch.ready`).
@MainActor
enum ShotVoiceOver {
    /// The frames on the screen of the elements VoiceOver reaches in
    /// `window`, in its reading order.
    static func frames(in window: UIWindow) -> [CGRect] {
        reached(below: window)
    }

    /// The frames of the elements VoiceOver reaches at `object`: none when
    /// the object is hidden from it, its own when it is an element, and
    /// otherwise those of what it contains. A view the app marks modal
    /// (`accessibilityViewIsModal`) hides its siblings, as an alert does
    /// the screen under it.
    private static func reached(below object: NSObject) -> [CGRect] {
        if object.accessibilityElementsHidden { return [] }
        if let view = object as? UIView, view.isHidden || view.alpha == 0 {
            return []
        }
        if object.isAccessibilityElement { return [object.accessibilityFrame] }
        let children = contents(of: object)
        let modal = children.filter { $0.accessibilityViewIsModal }
        return (modal.isEmpty ? children : modal).flatMap(reached(below:))
    }

    /// What `object` contains for VoiceOver: the elements it lists as an
    /// accessibility container, or a view's subviews.
    private static func contents(of object: NSObject) -> [NSObject] {
        if let elements = object.accessibilityElements {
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
