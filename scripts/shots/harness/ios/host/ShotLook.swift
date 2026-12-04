import SwiftUI
import UIKit

/// How the app draws its views in a shot: its appearance, its preferences
/// and its window.
@MainActor
protocol ShotLook {
    /// A dressing for one render of a scene: `view`, the scene's own, which
    /// the shot frames as `frame`.
    func dress(_ view: AnyView, framedAs frame: ShotFrame) throws
        -> any ShotDressing
}

/// The look of one render of one scene. The shots host app shows the
/// scenes of a launch one after another, each in a window of its own, and
/// lets go of a scene's dressing with its window, before the next scene.
/// A dressing that writes what outlives its scene, such as a preferences
/// suite, writes it whole each time the renderer dresses a scene.
@MainActor
protocol ShotDressing {
    /// The view the renderer hosts: the scene's view with what the app's
    /// windows give their content.
    var rootView: AnyView { get }

    /// Gives the shot's window, before the renderer shows it, what the app
    /// gives its windows, its appearance among it.
    func dress(_ window: UIWindow)
}

extension View {
    /// This view with animations off: a view that opens or moves after the
    /// window shows lands at once, so the shot never holds a frame partway
    /// through.
    func shotStill() -> some View {
        transaction {
            $0.animation = nil
            $0.disablesAnimations = true
        }
    }
}
