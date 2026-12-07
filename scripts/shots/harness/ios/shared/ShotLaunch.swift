import CoreGraphics

/// What the UI test and the shots host app say to each other. The UI test
/// launches the host once with the checker's `BUILDS_SHOTS_*` variables. The
/// host answers with a mark that lists the scenes the request selects, then
/// shows each of those scenes in turn, answering each with its marks: an
/// accessibility element of a window of its own, which no alert or sheet of
/// the scene hides, and which the element list leaves out. After each
/// answer, the host waits for the UI test to post `next`, then takes down
/// what it showed and goes on.
enum ShotLaunch {
    /// The prefix of the variables the UI test passes on to the host.
    static let variablePrefix = "BUILDS_SHOTS_"

    /// The identifier of the mark that lists the scenes the launch shows,
    /// in the order it shows them: those the request selects. The mark's
    /// label gives their ids, one a line.
    static let listed = "builds.shots.listed"

    /// The identifier of the mark that says why the host could not list the
    /// scenes, in its label.
    static let listingFailed = "builds.shots.failed"

    /// The identifier of the mark the host shows once it shows scene `id`
    /// settled. The mark's frame is the scene's frame on the screen. Its
    /// label gives the frames of the elements VoiceOver reaches in the
    /// scene's window and of its materials (`frames(from:)`), and its value
    /// the label of the element the UI test taps first (`ShotScene.taps`),
    /// and no value when the scene taps none.
    static func ready(_ id: String) -> String {
        "builds.shots.ready:\(id)"
    }

    /// The identifier of the mark the host shows at the frame of scene `id`
    /// once the scene's tap number `tap`, counted from 1, has changed the
    /// scene's window and the scene has settled again. Its label gives the
    /// frames of the elements VoiceOver then reaches and of the materials, as
    /// the ready mark's does, and its value the label of the tap that follows, or no value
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

    /// The frames on the screen that a mark's label gives.
    struct Frames: Equatable {
        /// Of the elements VoiceOver reaches.
        var reached: [CGRect] = []
        /// Of the boxes the system fills with a translucent material.
        var materials: [CGRect] = []
    }

    /// The word a line of a material's frame starts with.
    private static let material = "material"

    /// A mark's label giving the frames `reached` and `materials`: one a
    /// line, its x, y, width and height apart by spaces, after the word
    /// `material` for a material's.
    static func label(
        reaching reached: [CGRect],
        materials: [CGRect]
    ) -> String {
        let line = { (frame: CGRect) in
            "\(frame.minX) \(frame.minY) \(frame.width) \(frame.height)"
        }
        return
            (reached.map(line) + materials.map { "\(material) \(line($0))" })
            .joined(separator: "\n")
    }

    /// The frames a mark's `label` gives (`label(reaching:materials:)`); a
    /// line of another form fails.
    static func frames(from label: String) throws -> Frames {
        var frames = Frames()
        for line in label.split(separator: "\n") {
            var words = line.split(separator: " ")
            let isMaterial = words.first.map(String.init) == material
            if isMaterial { words.removeFirst() }
            let numbers = try words.map { word in
                guard let number = Double(word) else {
                    throw ShotError.reachedLine(String(line))
                }
                return number
            }
            guard numbers.count == 4 else {
                throw ShotError.reachedLine(String(line))
            }
            let frame = CGRect(
                x: numbers[0],
                y: numbers[1],
                width: numbers[2],
                height: numbers[3]
            )
            if isMaterial {
                frames.materials.append(frame)
            }
            else {
                frames.reached.append(frame)
            }
        }
        return frames
    }
}
