import CoreGraphics

/// Why a shot could not be taken.
enum ShotError: Error, CustomStringConvertible {
    /// A variable the checker sets for a capture is unset.
    case unset(String)
    case unknownSelection(String)
    case noBoardSize(String)
    case unreadableBoardSize(String)
    /// A component scene's board is wider or taller than the screen.
    case offScreen(String, CGSize, CGSize)
    /// The shots host app showed no mark for what the UI test waited on.
    case noMark(String)
    /// The UI test's process ended while it shot the scene it names, or
    /// before it shot any when it names none, and xcodebuild started the
    /// test again.
    case restarted(String?)
    /// The shots host app ended, such as by a crash, before it showed a mark
    /// for what the UI test waited on.
    case hostEnded(String)
    /// The shots host app said why it could not list the scenes or show a
    /// scene.
    case hostFailed(String, String)
    case pngEncodingFailed(String)
    /// The shots host app wrote no picture of a scene whose frame is taller
    /// than the screen.
    case noHostPicture(String)
    /// XCUITest gave a toggle a value other than 1 or 0.
    case toggleValue(String)
    /// XCUITest gave a progress bar a value that is no percent.
    case progressValue(String)
    /// The host app's tree held no window with the scene's identifier.
    case noScreenWindow(String)
    /// The scene's element list held other than one element with the label
    /// of one of its taps.
    case tapTarget(ShotTap, Int)
    /// A line of a scene mark's label gives no frame of what VoiceOver
    /// reaches.
    case reachedLine(String)

    var description: String {
        switch self {
        case .unset(let variable):
            "\(variable) is unset: take the shots through builds shots, which "
                + "sets it and its TEST_RUNNER_ copy"
        case .unknownSelection(let prefix):
            "no scene the run takes starts with \(prefix)"
        case .unreadableBoardSize(let entry):
            "the board sizes hold the unreadable entry \(entry)"
        case .noBoardSize(let id):
            "the boards' sizes list none for component scene \(id)"
        case .offScreen(let id, let size, let screen):
            "the board of component scene \(id) is \(points(size)) points, "
                + "wider or taller than the screen's \(points(screen))"
        case .noMark(let what):
            "the shots host app showed no mark for \(what) within "
                + "\(HangGuard.duration)"
        case .restarted(let scene):
            "the shots' UI test process ended while it shot "
                + (scene.map { "scene \($0)" } ?? "no scene yet")
                + ", and xcodebuild started the test again, so the capture "
                + "stops instead of taking the shots again; xcodebuild's "
                + "lines before \"Restarting after unexpected exit\" say why "
                + "the process ended"
        case .hostEnded(let what):
            "the shots host app ended before it showed a mark for \(what)"
        case .hostFailed(let what, let why):
            "the shots host app could not show \(what): \(why)"
        case .pngEncodingFailed(let id):
            "failed to PNG-encode scene \(id)"
        case .noHostPicture(let id):
            "the shots host app wrote no picture of scene \(id), whose frame "
                + "is taller than the screen"
        case .toggleValue(let value):
            "XCUITest gives a toggle the value \(value), which is neither on "
                + "(1) nor off (0)"
        case .progressValue(let value):
            "XCUITest gives a progress bar the value \(value), which is no "
                + "percent such as 45%"
        case .noScreenWindow(let id):
            "the tree of scene \(id) holds no window with the identifier "
                + "\(ShotLaunch.screen)"
        case .tapTarget(let tap, let count):
            "\(tap) finds \(count) elements with that label in the scene's "
                + "element list, not one"
        case .reachedLine(let line):
            "the shots host app gave \(line) for the frame of an element "
                + "VoiceOver reaches, which is no x, y, width and height"
        }
    }
}

/// One tap of a scene's taps (`ShotScene.taps`): the scene, the tap's
/// number counted from 1, and the label of the element it taps.
struct ShotTap: CustomStringConvertible {
    let scene: String
    let number: Int
    let label: String

    var description: String { "tap \(number) of scene \(scene) (\(label))" }
}

/// `size` as `<width>x<height>`, each in points with no fraction when it
/// has none.
private func points(_ size: CGSize) -> String {
    let number = { (value: CGFloat) in
        value.rounded() == value ? "\(Int(value))" : "\(value)"
    }
    return "\(number(size.width))x\(number(size.height))"
}
