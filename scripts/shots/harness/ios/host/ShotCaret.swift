import UIKit

/// Hides the text caret of each field and text view a shot draws. The caret
/// blinks, so two shots of one screen would differ where it shows, and a
/// board draws none. The field keeps the focus, and the keyboard stays up.
@MainActor
enum ShotCaret {
    /// Gives each text input below `view` a caret that draws nothing: UIKit
    /// draws a text input's caret in the cursor view of its selection
    /// display interaction, and shows it whenever the input takes the focus
    /// or its selection moves, so the host replaces the view rather than
    /// hiding it.
    static func hide(below view: UIView) {
        for interaction in view.interactions {
            guard
                let display = interaction as? UITextSelectionDisplayInteraction,
                !(display.cursorView is NoCaret)
            else { continue }
            display.cursorView = NoCaret()
        }
        for subview in view.subviews { hide(below: subview) }
    }
}

/// A caret that draws nothing and never blinks.
private final class NoCaret: UIView, UITextCursorView {
    var isBlinking = false

    func resetBlinkAnimation() {}
}
