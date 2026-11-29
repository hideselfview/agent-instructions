import CoreGraphics

/// What the UI test and the shots host app say to each other. The UI test
/// launches the host with the checker's `BUILDS_SHOTS_*` variables, and the
/// host answers each launch with a mark: an accessibility element of a
/// window of its own, which no alert or sheet of the scene hides, and which
/// the element list leaves out.
enum ShotLaunch {
    /// The variable that names the scene a launch shows. A launch without
    /// it lists the scenes the request selects instead.
    static let scene = "BUILDS_SHOTS_SCENE"

    /// The prefix of the variables the UI test passes on to the host.
    static let variablePrefix = "BUILDS_SHOTS_"

    /// The mark's identifier once the host shows the scene settled, or has
    /// listed the scenes. The mark's frame is the scene's frame on the
    /// screen, and a listing's mark gives the selected scenes' ids in its
    /// label, one a line. A scene's mark gives in its label the frames of
    /// the elements VoiceOver reaches in the scene's window (`reaching`),
    /// and in its value the label of the element the UI test taps first
    /// (`ShotScene.taps`), and no value when the scene taps none.
    static let ready = "builds.shots.ready"

    /// The identifier of the mark the host shows at the scene's frame once
    /// the scene's tap number `tap`, counted from 1, has changed the scene's
    /// window and the scene has settled again. Its label gives the frames of
    /// the elements VoiceOver then reaches, as the ready mark's does, and
    /// its value the label of the tap that follows, or no value after the
    /// last tap.
    static func opened(after tap: Int) -> String {
        "builds.shots.opened.\(tap)"
    }

    /// The mark's identifier when the host could not show the scene or list
    /// the scenes. Its label says why.
    static let failed = "builds.shots.failed"

    /// The identifier of the window that shows the scene, the one window of
    /// the host whose elements the element list holds. The system's windows,
    /// such as the keyboard's, and the mark's are left out.
    static let screen = "builds.shots.screen"

    /// A mark's label giving `frames`, the frames on the screen of the
    /// elements VoiceOver reaches: one a line, its x, y, width and height
    /// apart by spaces.
    static func label(reaching frames: [CGRect]) -> String {
        frames.map { "\($0.minX) \($0.minY) \($0.width) \($0.height)" }
            .joined(separator: "\n")
    }

    /// The frames a mark's `label` gives (`label(reaching:)`); a line of
    /// another form fails.
    static func reached(from label: String) throws -> [CGRect] {
        try label.split(separator: "\n")
            .map { line in
                let numbers = try line.split(separator: " ")
                    .map { word in
                        guard let number = Double(word) else {
                            throw ShotError.reachedLine(String(line))
                        }
                        return number
                    }
                guard numbers.count == 4 else {
                    throw ShotError.reachedLine(String(line))
                }
                return CGRect(
                    x: numbers[0],
                    y: numbers[1],
                    width: numbers[2],
                    height: numbers[3]
                )
            }
    }
}
