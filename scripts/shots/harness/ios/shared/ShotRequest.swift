import Foundation

/// What `builds shots take` asks a capture for, in the environment of the
/// app's shots test (`builds help`, SHOTS): the `BUILDS_SHOTS_*` variables,
/// and the folder Bazel keeps a test's own outputs in. The UI test passes
/// them on to the shots host app.
struct ShotRequest {
    /// The variable that names the folder each shot is written to.
    static let outputsVariable = "TEST_UNDECLARED_OUTPUTS_DIR"

    /// The folder each shot is written to.
    let out: URL

    /// The file in `folder` that holds scene `id`'s picture.
    static func picture(of id: String, in folder: URL) -> URL {
        folder.appendingPathComponent("\(id)@ios.png")
    }
    /// The scenes to take, each a board-name prefix or `=` and a whole board
    /// name; nil for every scene.
    let selection: [String]?
    /// The component scenes' board sizes (`ShotBoardSizes`).
    let boardSizes: String
    /// The request `environment` holds.
    init(_ environment: [String: String]) throws {
        func value(_ name: String) -> String? {
            environment[name].flatMap { $0.isEmpty ? nil : $0 }
        }
        guard let out = value(Self.outputsVariable) else {
            throw ShotError.unset(Self.outputsVariable)
        }
        guard let boardSizes = environment["BUILDS_SHOTS_BOARD_SIZES"] else {
            throw ShotError.unset("BUILDS_SHOTS_BOARD_SIZES")
        }
        self.out = URL(fileURLWithPath: out, isDirectory: true)
        self.boardSizes = boardSizes
        selection = value("BUILDS_SHOTS_SELECT")
            .map { $0.split(separator: ":").map(String.init) }
    }

    /// The scenes of `scenes`, each named by `id`, that this capture
    /// takes, in their order: those the selection picks, or all of them. An
    /// entry of the selection that picks none fails.
    func selected<Scene>(
        of scenes: [Scene],
        id: (Scene) -> String
    ) throws -> [Scene] {
        guard let selection else { return scenes }
        for entry in selection
        where !scenes.contains(where: { Self.picks(entry, id($0)) }) {
            throw ShotError.unknownSelection(entry)
        }
        return scenes.filter { scene in
            selection.contains { Self.picks($0, id(scene)) }
        }
    }

    /// `environment` asking for scenes `ids` alone: a selection of each
    /// whole id.
    static func selecting(
        _ ids: [String],
        in environment: [String: String]
    ) -> [String: String] {
        var asking = environment
        asking["BUILDS_SHOTS_SELECT"] = ids.map { "=\($0)" }
            .joined(separator: ":")
        return asking
    }

    /// Whether `entry` of a selection picks the scene named `id`: `=<name>`
    /// picks that name alone, and any other entry each name it starts, and
    /// the name it is with a trailing dot (`mac.welcome.` picks `mac.welcome`).
    private static func picks(_ entry: String, _ id: String) -> Bool {
        if entry.hasPrefix("=") { return id == entry.dropFirst() }
        return id.hasPrefix(entry)
            || (entry.hasSuffix(".") && id == entry.dropLast())
    }
}
