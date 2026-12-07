import UIKit

/// The boxes of a window of the shots host app that the system fills with a
/// translucent material, whose colours come from what is behind it, so that
/// the check compares none of them with a board's.
@MainActor
enum ShotMaterial {
    /// The class of the view that draws one list of a system menu, the menu's
    /// own or a submenu's. UIKit gives a menu no public class, and its
    /// accessibility tree gives it no type that tells it from another
    /// container, so the host matches the view by its class's name. The
    /// harness's tests fail when a system version names it otherwise.
    private static let menuList = "_UIContextMenuListView"

    /// The frames on the screen of the system menu lists `view` shows.
    static func frames(in view: UIView) -> [CGRect] {
        if view.isHidden || view.alpha == 0 { return [] }
        if String(describing: type(of: view)) == menuList {
            return [
                UIAccessibility.convertToScreenCoordinates(
                    view.bounds,
                    in: view
                )
            ]
        }
        return view.subviews.flatMap(frames(in:))
    }
}
