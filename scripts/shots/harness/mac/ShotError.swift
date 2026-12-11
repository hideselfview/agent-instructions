import CoreGraphics

/// Why a shot could not be taken.
enum ShotError: Error, CustomStringConvertible {
    /// A variable the checker sets for a capture is unset.
    case unset(String)
    case bitmapAllocationFailed(String)
    case pngEncodingFailed(String)
    case windowNotShared(String)
    /// The window server gives no frame for the scene's window.
    case windowNotListed(String)
    /// The window server shows no window for the scene: its frame there, and
    /// what the window server and the displays held then.
    case windowNotDrawn(String, CGRect, ShotWindowState)
    /// The scene's window never became key; `focus` is the app macOS named
    /// as the front app when the wait ended.
    case windowNotKey(String, focus: FocusHolder)
    /// Windows were still up once the scene's own window was closed, and
    /// `after` is why the scene was not captured, when it was not.
    case windowsLeftUp(String, [String], after: (any Error)?)
    case noScreen(String)
    /// The scene never reached the state its shot is taken in; `waitingFor`
    /// is the wait that ran out.
    case sceneNeverSettled(String, waitingFor: String)
    /// The sheet's captures with and without its shadow show its window at
    /// two sizes, so the shadow cannot be placed.
    case sheetShadowUnplaced(String)
    case noContentView(String)
    case noFrameView(String)
    case windowTooLarge(
        String,
        content: CGSize,
        window: CGSize,
        shown: CGSize,
        room: CGSize
    )
    case unknownSelection(String)
    case noBoardSize(String)
    case unreadableBoardSize(String)

    var description: String {
        switch self {
        case .unset(let variable):
            "\(variable) is unset: take the shots with builds shots take, "
                + "which sets it"
        case .unreadableBoardSize(let entry):
            "the board sizes hold the unreadable entry \(entry)"
        case .bitmapAllocationFailed(let id):
            "failed to allocate the capture bitmap for scene \(id)"
        case .pngEncodingFailed(let id):
            "failed to PNG-encode scene \(id)"
        case .windowNotShared(let id):
            "the window server shares no window for scene \(id)"
        case .windowNotListed(let id):
            "the window server gives no frame for scene \(id)'s window"
        case .windowNotDrawn(let id, let frame, let state):
            "the window server shows scene \(id)'s window with frame "
                + "\(frame), off the screen or empty. \(state.description)"
        case .windowNotKey(let id, .other(.some(let name), let pid)):
            "\(name) (pid \(pid)) kept the focus, so scene \(id) would draw "
                + "inactive"
        case .windowNotKey(let id, .other(nil, let pid)):
            "an app with no name (pid \(pid)) kept the focus, so scene \(id) "
                + "would draw inactive"
        case .windowNotKey(let id, .thisApp):
            "the shot test is the front app, but scene \(id)'s window never "
                + "became key, so it would draw inactive"
        case .windowNotKey(let id, .noApp):
            "macOS names no front app, and scene \(id)'s window never became "
                + "key, so it would draw inactive"
        case .windowsLeftUp(let id, let windows, let failure):
            "scene \(id) left these windows up: "
                + windows.joined(separator: "; ")
                + (failure.map { ". The scene had failed first: \($0)" } ?? "")
        case .sheetShadowUnplaced(let id):
            "scene \(id)'s sheet has no one wholly opaque box in its "
                + "captures with and without its shadow, so its shadow cannot "
                + "be placed"
        case .sceneNeverSettled(let id, let waitingFor):
            "scene \(id) was still waiting for \(waitingFor) when its "
                + "time ran out (\(HangGuard.duration) for a wait, "
                + "\(HangGuard.sceneDuration) for all of them), so no shot "
                + "was taken"
        case .noScreen(let id):
            "ScreenCaptureKit shares no shot display for scene \(id)'s window"
        case .noContentView(let id):
            "scene \(id)'s window has no content view"
        case .noFrameView(let id):
            "scene \(id)'s window has no frame view"
        case .windowTooLarge(
            let id,
            let content,
            let window,
            let shown,
            let room
        ):
            "scene \(id) asks for \(content) points of content, and its "
                + "window of \(window) points shows \(shown) of it, on a shot "
                + "display with a free area of \(room) points"
        case .noBoardSize(let id):
            "the boards' sizes list none for component scene \(id)"
        case .unknownSelection(let prefix):
            "no scene the run takes starts with \(prefix)"
        }
    }
}
