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
    /// The part of the selected scenes this capture takes, when several
    /// captures share the selection (`BUILDS_SHOTS_SLICE`): nil for all.
    let slice: Slice?

    /// Part `part` of `parts`, counted from 1: the scenes whose place in the
    /// selection, counted from 0, leaves `part - 1` when divided by `parts`.
    /// Slices of one selection take every scene between them, each in one.
    struct Slice {
        let part: Int
        let parts: Int

        /// The slice `text` gives, `<part>/<parts>`.
        init(_ text: String) throws {
            let numbers =
                text.split(
                    separator: "/",
                    omittingEmptySubsequences: false
                )
                .map { Int($0) }
            guard numbers.count == 2, let part = numbers[0],
                let parts = numbers[1], part >= 1, part <= parts
            else {
                throw ShotError.slice(text)
            }
            self.part = part
            self.parts = parts
        }

        /// The members of `scenes` in this slice.
        func of(_ scenes: [String]) -> [String] {
            scenes.enumerated()
                .filter { $0.offset % parts == part - 1 }
                .map(\.element)
        }
    }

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
        slice = try value("BUILDS_SHOTS_SLICE").map(Slice.init)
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
    /// picks that name alone, and any other entry each name it starts, and
    /// the name it is with a trailing dot (`mac.welcome.` picks `mac.welcome`).
    private static func picks(_ entry: String, _ id: String) -> Bool {
        if entry.hasPrefix("=") { return id == entry.dropFirst() }
        return id.hasPrefix(entry)
            || (entry.hasSuffix(".") && id == entry.dropLast())
    }
}
