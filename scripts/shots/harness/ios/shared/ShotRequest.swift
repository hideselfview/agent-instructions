import Foundation

/// What the checker asks a capture for, in the `BUILDS_SHOTS_*` variables it
/// runs the app's capture command with (`builds help`, APP BUILDS). Xcode
/// passes the UI test each `TEST_RUNNER_` copy under the plain name, and the
/// UI test passes them on to the shots host app.
struct ShotRequest {
    /// The folder each shot is written to.
    let out: URL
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

    /// The ids of `ids` the run takes: those the selection picks, or all of
    /// them. An entry of the selection that picks none fails.
    func selected(of ids: [String]) throws -> [String] {
        guard let selection else { return ids }
        for entry in selection
        where !ids.contains(where: { Self.picks(entry, $0) }) {
            throw ShotError.unknownSelection(entry)
        }
        return ids.filter { id in selection.contains { Self.picks($0, id) } }
    }

    /// Whether `entry` of a selection picks the scene named `id`: `=<name>`
    /// picks that name alone, and any other entry each name it starts.
    private static func picks(_ entry: String, _ id: String) -> Bool {
        entry.hasPrefix("=") ? id == entry.dropFirst() : id.hasPrefix(entry)
    }
}
