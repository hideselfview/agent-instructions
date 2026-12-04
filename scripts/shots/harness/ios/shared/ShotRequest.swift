import Foundation

/// What the checker asks a capture for, in the `BUILDS_SHOTS_*` variables it
/// runs the app's capture command with (`builds help`, APP BUILDS). Xcode
/// passes the UI test each `TEST_RUNNER_` copy under the plain name, and the
/// UI test passes them on to the shots host app.
struct ShotRequest {
    /// The folder each shot is written to.
    let out: URL

    /// The file in `folder` that holds scene `id`'s picture.
    static func picture(of id: String, in folder: URL) -> URL {
        folder.appendingPathComponent("\(id)@ios.png")
    }
    /// The scenes to take, each a board-name prefix or `=` and a whole board
    /// name; nil for every scene.
    let selection: [String]?
    /// The file of the component scenes' board sizes.
    let boardSizes: URL
    /// The request `environment` holds.
    init(_ environment: [String: String]) throws {
        func value(_ name: String) -> String? {
            environment[name].flatMap { $0.isEmpty ? nil : $0 }
        }
        guard let out = value("BUILDS_SHOTS_OUT") else {
            throw ShotError.unset("BUILDS_SHOTS_OUT")
        }
        guard let boardSizes = value("BUILDS_SHOTS_BOARD_SIZES") else {
            throw ShotError.unset("BUILDS_SHOTS_BOARD_SIZES")
        }
        self.out = URL(fileURLWithPath: out, isDirectory: true)
        self.boardSizes = URL(fileURLWithPath: boardSizes)
        selection = value("BUILDS_SHOTS_SELECT")
            .map { $0.split(separator: ",").map(String.init) }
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
            .joined(separator: ",")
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
