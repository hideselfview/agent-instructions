import CoreGraphics

/// What the UI test and the shots host app say to each other. The UI test
/// launches the host once with the checker's `BUILDS_SHOTS_*` variables. The
/// host answers with a mark that lists the scenes of its share, then shows
/// each of those scenes in turn, answering each with its marks: an
/// accessibility element of a window of its own, which no alert or sheet of
/// the scene hides, and which the element list leaves out. After each
/// answer, the host waits for the UI test to post `next`, then takes down
/// what it showed and goes on.
enum ShotLaunch {
    /// The prefix of the variables the UI test passes on to the host.
    static let variablePrefix = "BUILDS_SHOTS_"

    /// The identifier of the mark that lists the scenes the launch shows,
    /// in the order it shows them: those the request selects, of the
    /// request's slice when it names one. The mark's label gives their ids,
    /// one a line.
    static let listed = "builds.shots.listed"

    /// The identifier of the mark that says why the host could not list the
    /// scenes, in its label.
    static let listingFailed = "builds.shots.failed"

    /// The identifier of the mark the host shows once it shows scene `id`
    /// settled. The mark's frame is the scene's frame on the screen. Its
    /// label gives the frames of the elements VoiceOver reaches in the
    /// scene's window (`reaching`), and its value the label of the element
    /// the UI test taps first (`ShotScene.taps`), and no value when the
    /// scene taps none.
    static func ready(_ id: String) -> String {
        "builds.shots.ready:\(id)"
    }

    /// The identifier of the mark the host shows at the frame of scene `id`
    /// once the scene's tap number `tap`, counted from 1, has changed the
    /// scene's window and the scene has settled again. Its label gives the
    /// frames of the elements VoiceOver then reaches, as the ready mark's
    /// does, and its value the label of the tap that follows, or no value
    /// after the last tap.
    static func opened(_ id: String, after tap: Int) -> String {
        "builds.shots.opened.\(tap):\(id)"
    }

    /// The identifier of the mark the host shows when it could not show
    /// scene `id`. Its label says why.
    static func failed(_ id: String) -> String {
        "builds.shots.failed:\(id)"
    }

    /// The name of the Darwin notification the UI test posts once it is
    /// done with what the host shows: the listing, or a scene, shot or
    /// failed. The host then takes it down and shows the next scene. Each
    /// simulator device has a notification center of its own, which no
    /// other device and no Mac process posts to, and a device runs one
    /// capture at a time.
    static let next = "builds.shots.next"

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
