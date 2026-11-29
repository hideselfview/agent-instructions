/// Why a shot could not be taken.
enum ShotError: Error, CustomStringConvertible {
    /// A variable the checker sets for a capture is unset.
    case unset(String)
    case unknownSelection(String)
    case noBoardSize(String)
    /// The UI test asked the shots host app for a scene it has not got.
    case unknownScene(String)
    /// The shots host app showed no mark for what the launch was for.
    case noMark(String)
    /// The shots host app said why it could not answer the launch.
    case hostFailed(String, String)
    case pngEncodingFailed(String)
    /// XCUITest gave a toggle a value other than 1 or 0.
    case toggleValue(String)

    var description: String {
        switch self {
        case .unset(let variable):
            "\(variable) is unset: take the shots through builds shots, which "
                + "sets it and its TEST_RUNNER_ copy"
        case .unknownSelection(let prefix):
            "no scene the run takes starts with \(prefix)"
        case .noBoardSize(let id):
            "the boards' sizes list none for component scene \(id)"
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
        }
    }
}
