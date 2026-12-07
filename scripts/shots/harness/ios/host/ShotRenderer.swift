import SwiftUI
import UIKit

/// Shows the scenes of a launch for the UI test to shoot, one after another.
/// Each scene's dressed view is hosted in a `UIHostingController` in a
/// window of its own on the app's window scene, filling the screen or, for
/// a component, at its board's size in the middle of it; a component whose
/// board the screen cannot hold fails. A screen whose board is taller than
/// the screen gets a window as tall as the board, and the renderer draws its
/// picture from that window, since a screenshot shows only the screen. Once
/// the view has settled, the renderer shows the mark whose frame is the
/// scene's frame on the screen.
@MainActor
enum ShotRenderer {
    /// Answers the launch on `windowScene`, as `environment` asks for it
    /// (`ShotLaunch`): lists the scenes of `scenes` the request selects,
    /// then shows each of them in turn, drawn in `look` and settled.
    /// After each answer it waits for the UI test's `next`, then takes down
    /// the windows of the answer, which `shown` keeps meanwhile, and goes
    /// on. A scene starts from nothing the scene before it left: a window
    /// and view state of its own, a dressing of its own, and the stores its
    /// stage builds.
    static func run(
        on windowScene: UIWindowScene,
        scenes: [ShotScene],
        look: any ShotLook,
        environment: [String: String],
        keeping shown: ShotWindows
    ) async {
        // UIKit's own transitions, such as an alert's presentation, land at
        // once, as `shotStill` makes SwiftUI's: the screenshot shows what
        // the screen draws, partway through an animation or not.
        UIView.setAnimationsEnabled(false)
        ShotNext.listen()
        let keyboard = ShotKeyboard()
        let selected: [ShotScene]
        let boardSizes: ShotBoardSizes
        let out: URL
        do {
            let request = try ShotRequest(environment)
            selected = try request.selected(of: scenes, id: \.id)
            boardSizes = try ShotBoardSizes(contentsOf: request.boardSizes)
            out = request.out
        }
        catch {
            shown.keep(
                ShotMark.show(
                    ShotLaunch.listingFailed,
                    saying: { "\(error)" },
                    value: nil,
                    at: nil,
                    on: windowScene
                )
            )
            return
        }
        shown.keep(
            ShotMark.show(
                ShotLaunch.listed,
                saying: { selected.map(\.id).joined(separator: "\n") },
                value: nil,
                at: nil,
                on: windowScene
            )
        )
        await ShotNext.heard()
        shown.takeDown()
        for scene in selected {
            let answer = Task {
                await self.answer(
                    scene,
                    in: look,
                    boardSizes: boardSizes,
                    out: out,
                    keyboard: keyboard,
                    on: windowScene,
                    keeping: shown
                )
            }
            await ShotNext.heard()
            // The UI test may be done before the answer is, such as when a
            // tap found nothing to tap.
            answer.cancel()
            await answer.value
            shown.takeDown()
        }
    }

    /// Shows `scene` drawn in `look` and settled, with a mark each time the
    /// scene settles: once it shows, and after each tap. Each mark gives
    /// the label of the tap that follows it, and the last gives none. When
    /// the scene cannot be shown, shows the mark that says why instead.
    /// `shown` keeps each window the scene shows. Returns once the last
    /// mark shows, or when the task is cancelled.
    private static func answer(
        _ scene: ShotScene,
        in look: any ShotLook,
        boardSizes: ShotBoardSizes,
        out: URL,
        keyboard: ShotKeyboard,
        on windowScene: UIWindowScene,
        keeping shown: ShotWindows
    ) async {
        do {
            try await keyboard.down()
            let settled = try await show(
                scene,
                in: look,
                boardSizes: boardSizes,
                on: windowScene,
                keeping: shown
            )
            let labels = scene.taps.labels
            let mark = { (identifier: String, next: Int) in
                shown.keep(
                    ShotMark.show(
                        identifier,
                        saying: {
                            ShotLaunch.label(
                                reaching: ShotVoiceOver.frames(
                                    in: settled.window
                                ),
                                materials: ShotMaterial.frames(
                                    in: settled.window
                                )
                            )
                        },
                        value: labels.indices.contains(next)
                            ? labels[next] : nil,
                        at: settled.frame,
                        on: windowScene
                    )
                )
            }
            if labels.isEmpty {
                try picture(of: settled, as: scene.id, into: out)
            }
            mark(ShotLaunch.ready(scene.id), 0)
            for tap in labels.indices.map({ $0 + 1 }) {
                try await settleAfterTap(settled)
                if tap == labels.count {
                    try picture(of: settled, as: scene.id, into: out)
                }
                mark(ShotLaunch.opened(scene.id, after: tap), tap)
            }
        }
        catch {
            if Task.isCancelled { return }
            shown.keep(
                ShotMark.show(
                    ShotLaunch.failed(scene.id),
                    saying: { "\(error)" },
                    value: nil,
                    at: nil,
                    on: windowScene
                )
            )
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
        /// Whether the window is taller than the screen, so that the
        /// renderer draws the picture from it.
        let tall: Bool
    }

    /// Writes the pixels of `shown`'s frame, drawn from its window, as
    /// `<id>@ios.png` in `folder`, when the window is taller than the
    /// screen; the UI test cuts every other picture from a screenshot.
    private static func picture(
        of shown: Shown,
        as id: String,
        into folder: URL
    ) throws {
        guard shown.tall else { return }
        let picture = UIGraphicsImageRenderer(size: shown.frame.size)
            .image {
                context in
                shown.window.drawHierarchy(
                    in: shown.window.bounds,
                    afterScreenUpdates: true
                )
            }
        guard let data = picture.pngData() else {
            throw ShotError.pngEncodingFailed(id)
        }
        try data.write(to: ShotRequest.picture(of: id, in: folder))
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
    /// it has settled, with the scene's frame on the screen. `shown` keeps
    /// the window from when it shows. A component is drawn at its size in
    /// `boardSizes`, which must fit on the screen: a frame past the screen's
    /// edge would give a picture that the screenshot cuts short and an
    /// element list of the whole frame.
    private static func show(
        _ scene: ShotScene,
        in look: any ShotLook,
        boardSizes: ShotBoardSizes,
        on windowScene: UIWindowScene,
        keeping shown: ShotWindows
    ) async throws -> Shown {
        let stage = try scene.stage()
        let dressing = try look.dress(stage.view, framedAs: scene.frame)
        let window = UIWindow(windowScene: windowScene)
        window.accessibilityIdentifier = ShotLaunch.screen
        let hosting = UIHostingController(
            rootView: dressing.rootView.shotStill()
        )
        let frame: CGRect
        var tall = false
        switch scene.frame {
        case .screen:
            // A board taller than the screen gets a window as tall as the
            // board, so the view draws the page below the screen's edge.
            if let board = boardSizes.listed(scene.id),
                board.height > window.bounds.height
            {
                window.frame.size.height = board.height
                tall = true
            }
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
        shown.keep(window)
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
            stage: stage,
            tall: tall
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
            if isReady(), isDrawn(host) {
                ShotCaret.hide(below: window)
                return
            }
        }
    }

    /// The frames of every view below `view`, depth first.
    private static func frames(below view: UIView) -> [CGRect] {
        view.subviews.flatMap { [$0.frame] + frames(below: $0) }
    }
}

/// The windows the host shows for what it answers now: the listing's mark,
/// or a scene's window and marks. The host keeps them until the UI test is
/// done with them, then takes them down before it shows the next scene.
@MainActor
final class ShotWindows {
    private var windows: [UIWindow] = []

    func keep(_ window: UIWindow) {
        windows.append(window)
    }

    /// Takes down each window kept: ends its editing, so that the keyboard
    /// a field of it brought up goes down, hides it, and lets go of its
    /// content, what it presents over the content with it.
    func takeDown() {
        for window in windows {
            window.endEditing(true)
            window.isHidden = true
            window.rootViewController = nil
        }
        windows = []
    }
}
