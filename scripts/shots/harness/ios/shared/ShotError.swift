import CoreGraphics

/// Why a shot could not be taken.
enum ShotError: Error, CustomStringConvertible {
    /// A variable the checker sets for a capture is unset.
    case unset(String)
    case unknownSelection(String)
    case noBoardSize(String)
    /// A component scene's board is wider or taller than the screen.
    case offScreen(String, CGSize, CGSize)
    /// The UI test asked the shots host app for a scene it has not got.
    case unknownScene(String)
    /// The shots host app showed no mark for what the launch was for.
    case noMark(String)
    /// The shots host app said why it could not answer the launch.
    case hostFailed(String, String)
    case pngEncodingFailed(String)
    /// XCUITest gave a toggle a value other than 1 or 0.
    case toggleValue(String)
    /// XCUITest gave a progress bar a value that is no percent.
    case progressValue(String)
    /// The host app's tree held no window with the scene's identifier.
    case noScreenWindow(String)
    /// The scene's element list held other than one element with the label
    /// its `taps` names: the scene, the label, and how many it held.
    case tapTarget(String, String, Int)
    /// The scene's elements did not change and hold still after the tap,
    /// within the hang guard: the scene and what it taps.
    case tapOpenedNothing(String, String)

    var description: String {
        switch self {
        case .unset(let variable):
            "\(variable) is unset: take the shots through builds shots, which "
                + "sets it and its TEST_RUNNER_ copy"
        case .unknownSelection(let prefix):
            "no scene the run takes starts with \(prefix)"
        case .noBoardSize(let id):
            "the boards' sizes list none for component scene \(id)"
        case .offScreen(let id, let size, let screen):
            "the board of component scene \(id) is \(points(size)) points, "
                + "wider or taller than the screen's \(points(screen))"
        case .unknownScene(let id):
            "the shots host app has no scene \(id)"
        case .noMark(let what):
            "the shots host app showed no mark for \(what) within "
                + "\(HangGuard.duration)"
        case .hostFailed(let what, let why):
            "the shots host app could not show \(what): \(why)"
        case .pngEncodingFailed(let id):
            "failed to PNG-encode scene \(id)"
        case .toggleValue(let value):
            "XCUITest gives a toggle the value \(value), which is neither on "
                + "(1) nor off (0)"
        case .progressValue(let value):
            "XCUITest gives a progress bar the value \(value), which is no "
                + "percent such as 45%"
        case .noScreenWindow(let id):
            "the tree of scene \(id) holds no window with the identifier "
                + "\(ShotLaunch.screen)"
        case .tapTarget(let id, let taps, let count):
            "scene \(id) taps \(taps), and its element list holds \(count) "
                + "elements with that label, not one"
        case .tapOpenedNothing(let id, let taps):
            "after scene \(id) tapped \(taps), its elements did not change "
                + "and then stop changing within \(HangGuard.duration)"
        }
    }
}

/// `size` as `<width>x<height>`, each in points with no fraction when it
/// has none.
private func points(_ size: CGSize) -> String {
    let number = { (value: CGFloat) in
        value.rounded() == value ? "\(Int(value))" : "\(value)"
    }
    return "\(number(size.width))x\(number(size.height))"
}
