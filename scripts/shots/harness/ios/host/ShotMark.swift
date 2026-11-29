import UIKit

/// The mark that answers a launch of the shots host app (`ShotLaunch`): an
/// accessibility element in a window of its own over the scene's, so that
/// an alert or a sheet the scene shows, which hides the scene's window from
/// accessibility, leaves it readable. The window is clear and takes no
/// touches, so the screenshot and the scene show nothing of it.
@MainActor
enum ShotMark {
    /// Shows the mark `identifier` on `windowScene`, with the label `label`
    /// gives each time XCUITest reads it, and `value`, at `frame` on the
    /// screen, or over the whole screen. Returns its window, which shows the
    /// mark while it is kept.
    static func show(
        _ identifier: String,
        saying label: @escaping @MainActor () -> String,
        value: String?,
        at frame: CGRect?,
        on windowScene: UIWindowScene
    ) -> UIWindow {
        let window = UIWindow(windowScene: windowScene)
        window.windowLevel = .alert + 1
        window.isUserInteractionEnabled = false
        window.backgroundColor = .clear
        let root = UIViewController()
        root.view.backgroundColor = .clear
        let mark = Mark(frame: frame ?? window.bounds, label: label)
        mark.backgroundColor = .clear
        mark.isAccessibilityElement = true
        mark.accessibilityIdentifier = identifier
        mark.accessibilityValue = value
        root.view.addSubview(mark)
        window.rootViewController = root
        window.isHidden = false
        return window
    }

    /// The mark's view, whose accessibility label is read when XCUITest
    /// asks for it, so that it says what is true at the snapshot the UI
    /// test takes, after a keyboard that showed later moved the scene.
    private final class Mark: UIView {
        private let label: @MainActor () -> String

        init(frame: CGRect, label: @escaping @MainActor () -> String) {
            self.label = label
            super.init(frame: frame)
        }

        @available(*, unavailable)
        required init?(coder: NSCoder) {
            fatalError("a mark is made in code")
        }

        override var accessibilityLabel: String? {
            get { label() }
            set {}
        }
    }
}
