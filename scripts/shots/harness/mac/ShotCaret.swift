import AppKit

/// Hides the text caret of each field and text view a shot draws. The caret
/// blinks, so two captures of one screen would differ where it shows, and a
/// board draws none. The field keeps the focus, so it draws its focus ring
/// as the app does.
@MainActor
enum ShotCaret {
    /// The carets of a shot's windows, as `hide` found them.
    struct Found {
        /// Whether a caret showed, faded or moved as `hide` found it: AppKit
        /// shows a caret again as its field takes the focus or its selection
        /// moves.
        let showed: Bool
        /// Each caret's frame in its window.
        let frames: [CGRect]
    }

    /// Hides the caret of each text view below the frame view of each of
    /// `windows`, a focused field's editor among them, at once, with no fade
    /// or slide left running, and commits the change.
    @discardableResult
    static func hide(in windows: [NSWindow]) -> Found {
        var showed = false
        var frames: [CGRect] = []
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        for window in windows {
            for indicator in indicators(in: window) {
                showed = showed || shows(indicator)
                frames.append(indicator.convert(indicator.bounds, to: nil))
                indicator.displayMode = .hidden
                indicator.isHidden = true
                // A caret AppKit shows again before the capture draws in
                // no colour, and with no effects view beside it, such as
                // the input source's.
                indicator.color = .clear
                indicator.automaticModeOptions = []
                stopAnimations(of: indicator.layer)
            }
        }
        CATransaction.commit()
        CATransaction.flush()
        return Found(showed: showed, frames: frames)
    }

    /// The insertion indicators below the frame view of `window`: each text
    /// view, a focused field's editor among them, draws its caret through
    /// one.
    private static func indicators(in window: NSWindow)
        -> [NSTextInsertionIndicator]
    {
        guard let top = window.contentView?.superview ?? window.contentView
        else { return [] }
        return indicators(below: top)
    }

    private static func indicators(below view: NSView)
        -> [NSTextInsertionIndicator]
    {
        (view as? NSTextInsertionIndicator).map { [$0] } ?? []
            + view.subviews.flatMap(indicators(below:))
    }

    /// Whether `indicator` shows, or fades while it hides.
    private static func shows(_ indicator: NSTextInsertionIndicator) -> Bool {
        indicator.displayMode != .hidden || !indicator.isHidden
            || indicator.color != .clear || animates(indicator.layer)
    }

    private static func animates(_ layer: CALayer?) -> Bool {
        guard let layer else { return false }
        return layer.animationKeys()?.isEmpty == false
            || (layer.sublayers ?? []).contains(where: animates)
    }

    private static func stopAnimations(of layer: CALayer?) {
        guard let layer else { return }
        layer.removeAllAnimations()
        for sublayer in layer.sublayers ?? [] { stopAnimations(of: sublayer) }
    }
}
