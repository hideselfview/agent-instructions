import SwiftUI
import UIKit

/// One screen of the app to shoot: the name of the design board it is
/// compared with (`<app>.<area>.<screen>[.<state>]`), what the shot takes
/// in, and a builder for the composed production view and what it waits
/// for.
///
/// `builds shots` reads which scenes an app declares from its source, so a
/// scene's id is written as a string literal of its board name.
@MainActor
struct ShotScene {
    let id: String
    var frame: ShotFrame = .screen
    /// The elements the runner taps in turn once the scene has settled, to
    /// open what they open, such as a menu and then a sheet one of its items
    /// opens, before it takes the shot. None for a scene shot as it first
    /// shows.
    var taps: ShotTaps = []
    let stage: () throws -> ShotStage
}

/// The labels of the elements a scene taps, in order: each tap taps the one
/// element of the scene's element list with its label, once what the tap
/// before it opened has settled. A scene names one tap as its label alone
/// (`taps: "View"`), and several as a list (`taps: ["View", "Details"]`).
struct ShotTaps: ExpressibleByStringLiteral, ExpressibleByArrayLiteral {
    let labels: [String]

    init(stringLiteral label: String) { labels = [label] }

    init(arrayLiteral labels: String...) { self.labels = labels }
}

/// A scene's view, built with its fixture, and whether what the view shows
/// has arrived: the reads it makes off the main thread answered and taken
/// up, an image decoded. The scene knows which reads it needs, so it says
/// when they are done; a scene whose views read nothing off the main thread
/// is ready at once.
@MainActor
struct ShotStage {
    let view: AnyView
    /// Whether the hosted tree shows what the scene is about, read after
    /// each layout, for what a view builds from a read it makes itself and
    /// no store publishes, such as a text field holding a loaded value.
    let isDrawn: @MainActor (UIView) -> Bool
    /// Read under observation tracking, so it holds only what is
    /// observable: what a store publishes, or a fake records.
    let isReady: @MainActor () -> Bool

    init(
        _ view: some View,
        isReady: @escaping @MainActor () -> Bool = { true },
        isDrawn: @escaping @MainActor (UIView) -> Bool = { _ in true }
    ) {
        self.view = AnyView(view)
        self.isReady = isReady
        self.isDrawn = isDrawn
    }
}

/// What a shot takes in. The status bar and the home indicator are the
/// system's, drawn over the screen in every shot: an app's boards name them
/// as parts the shots leave out (`shots-unshot`).
enum ShotFrame {
    /// The whole screen of the simulator, the view in a window that fills
    /// it, with the safe areas the app's own window gets.
    case screen
    /// A design-system component, drawn at its board's size, the box of
    /// what the preview row's cell holds (`ShotBoardSizes`), in the middle
    /// of the screen.
    case component
}
