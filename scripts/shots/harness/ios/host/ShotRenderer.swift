import SwiftUI
import UIKit

/// Shows a `ShotScene` for the UI test to shoot. The dressed view is hosted
/// in a `UIHostingController` in a window of its own on the app's window
/// scene, filling the screen or, for a component, at its board's size in
/// the middle of it; a component whose board the screen cannot hold fails.
/// Once the view has settled, the renderer shows the mark whose frame is
/// the scene's frame on the screen.
@MainActor
enum ShotRenderer {
    /// The answer to this launch on `windowScene`, as `environment` asks for
    /// it (`ShotLaunch`): a listing of the scenes of `scenes` the request
    /// selects, or the scene it names, drawn in `look` and settled. Returns
    /// the windows the answer shows, which the caller keeps.
    static func answer(
        on windowScene: UIWindowScene,
        scenes: [ShotScene],
        look: any ShotLook,
        environment: [String: String]
    ) async -> [UIWindow] {
        do {
            let request = try ShotRequest(environment)
            let selected = try request.selected(of: scenes.map(\.id))
            guard let id = environment[ShotLaunch.scene] else {
                return [
                    ShotMark.show(
                        ShotLaunch.ready,
                        saying: { selected.joined(separator: "\n") },
                        value: nil,
                        at: nil,
                        on: windowScene
                    )
                ]
            }
            guard let scene = scenes.first(where: { $0.id == id }) else {
                throw ShotError.unknownScene(id)
            }
            let shown = try await show(
                scene,
                in: look,
                boardSizes: try ShotBoardSizes(contentsOf: request.boardSizes),
                on: windowScene
            )
            // The scene's window, then a mark each time the scene settles:
            // once it shows, and after each tap. Each mark gives the label
            // of the tap that follows it, and the last gives none.
            let labels = scene.taps.labels
            let mark = { (identifier: String, next: Int) in
                ShotMark.show(
                    identifier,
                    saying: {
                        ShotLaunch.label(
                            reaching: ShotVoiceOver.frames(in: shown.window)
                        )
                    },
                    value: labels.indices.contains(next) ? labels[next] : nil,
                    at: shown.frame,
                    on: windowScene
                )
            }
            var windows = [shown.window, mark(ShotLaunch.ready, 0)]
            for tap in labels.indices.map({ $0 + 1 }) {
                try await settleAfterTap(shown)
                windows.append(mark(ShotLaunch.opened(after: tap), tap))
            }
            return windows
        }
        catch {
            return [
                ShotMark.show(
                    ShotLaunch.failed,
                    saying: { "\(error)" },
                    value: nil,
                    at: nil,
                    on: windowScene
                )
            ]
        }
    }

    /// A scene the renderer shows, settled.
    private struct Shown {
        /// The window that shows the scene.
        let window: UIWindow
        /// The scene's frame on the screen.
        let frame: CGRect
        /// The hosting controller's view, which `stage` reads.
        let host: UIView
        let stage: ShotStage
    }

    /// Returns once the UI test's next tap of what `shown` taps
    /// (`ShotScene.taps`) has changed a frame in its window, such as by opening a menu or a
    /// sheet, and the scene has settled again.
    private static func settleAfterTap(_ shown: Shown) async throws {
        let closed = frames(below: shown.window)
        try await Wait.untilLaidOut(shown.window) {
            frames(below: shown.window) != closed
        }
        try await settle(
            shown.window,
            host: shown.host,
            until: shown.stage.isReady,
            drawn: shown.stage.isDrawn
        )
    }

    /// `scene` drawn in `look` in a window of its own on `windowScene`, once
    /// it has settled, with the scene's frame on the screen. A component is
    /// drawn at its size in `boardSizes`, which must fit on the screen: a
    /// frame past the screen's edge would give a picture that the screenshot
    /// cuts short and an element list of the whole frame.
    private static func show(
        _ scene: ShotScene,
        in look: any ShotLook,
        boardSizes: ShotBoardSizes,
        on windowScene: UIWindowScene
    ) async throws -> Shown {
        // UIKit's own transitions, such as an alert's presentation, land at
        // once, as `shotStill` makes SwiftUI's: the screenshot shows what
        // the screen draws, partway through an animation or not.
        UIView.setAnimationsEnabled(false)
        let stage = try scene.stage()
        let dressing = try look.dress(stage.view, framedAs: scene.frame)
        let window = UIWindow(windowScene: windowScene)
        window.accessibilityIdentifier = ShotLaunch.screen
        let hosting = UIHostingController(
            rootView: dressing.rootView.shotStill()
        )
        let frame: CGRect
        switch scene.frame {
        case .screen:
            window.rootViewController = hosting
            frame = window.bounds
        case .component:
            let size = try boardSizes.size(of: scene.id)
            let screen = window.bounds.size
            guard size.width <= screen.width, size.height <= screen.height
            else {
                throw ShotError.offScreen(scene.id, size, screen)
            }
            // On whole points, so the shot's crop of the screenshot falls
            // on whole pixels.
            let origin = CGPoint(
                x: ((window.bounds.width - size.width) / 2).rounded(.down),
                y: ((window.bounds.height - size.height) / 2).rounded(.down)
            )
            frame = CGRect(origin: origin, size: size)
            // A component drawn in the middle of the screen is under no bar.
            hosting.safeAreaRegions = []
            let holder = UIViewController()
            holder.addChild(hosting)
            holder.view.addSubview(hosting.view)
            hosting.view.frame = frame
            hosting.didMove(toParent: holder)
            window.rootViewController = holder
        }
        dressing.dress(window)
        window.makeKeyAndVisible()
        try await settle(
            window,
            host: hosting.view,
            until: stage.isReady,
            drawn: stage.isDrawn
        )
        return Shown(
            window: window,
            frame: frame,
            host: hosting.view,
            stage: stage
        )
    }

    /// Wait until the scene says what it shows has arrived, then until no
    /// frame in `window` moves across an idle of the main run loop, and
    /// again if coming to rest asked for more. The window holds what the
    /// view presents over itself, such as an alert or a sheet. The awaits
    /// are what let the scene's main-actor work run; blocking the main
    /// thread would starve it.
    ///
    /// An idle can come while main-actor work is still queued, so a tree
    /// can read the same across one before a chain of main-actor steps that
    /// moves no frame has done anything; a scene whose reads start that way
    /// names in `isReady` what they bring, such as a store's list. What a
    /// view builds from a read it makes itself, which no store publishes, is
    /// named in `isDrawn`, read from the laid-out tree of `host`.
    private static func settle(
        _ window: UIWindow,
        host: UIView,
        until isReady: @MainActor () -> Bool,
        drawn isDrawn: @MainActor (UIView) -> Bool
    ) async throws {
        while true {
            try await Wait.until { isReady() }
            try await Wait.untilLaidOut(host) { isDrawn(host) }
            try await Wait.untilSteady {
                window.layoutIfNeeded()
                return frames(below: window)
            }
            if isReady(), isDrawn(host) { return }
        }
    }

    /// The frames of every view below `view`, depth first.
    private static func frames(below view: UIView) -> [CGRect] {
        view.subviews.flatMap { [$0.frame] + frames(below: $0) }
    }
}
