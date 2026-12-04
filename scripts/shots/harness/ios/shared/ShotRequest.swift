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
        func of<Scene>(_ scenes: [Scene]) -> [Scene] {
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

    /// The scenes of `scenes`, each named by `id`, that this capture
    /// takes, in their order: those the selection picks, or all of them,
    /// and of those the slice's part when the request names one. An entry
    /// of the selection that picks none fails.
    func share<Scene>(
        of scenes: [Scene],
        id: (Scene) -> String
    ) throws -> [Scene] {
        let selected: [Scene]
        if let selection {
            for entry in selection
            where !scenes.contains(where: { Self.picks(entry, id($0)) }) {
                throw ShotError.unknownSelection(entry)
            }
            selected = scenes.filter { scene in
                selection.contains { Self.picks($0, id(scene)) }
            }
        }
        else {
            selected = scenes
        }
        return slice?.of(selected) ?? selected
    }

    /// `environment` asking for scenes `ids` alone: a selection of each
    /// whole id, and no slice.
    static func selecting(
        _ ids: [String],
        in environment: [String: String]
    ) -> [String: String] {
        var asking = environment
        asking["BUILDS_SHOTS_SELECT"] = ids.map { "=\($0)" }
            .joined(separator: ",")
        asking["BUILDS_SHOTS_SLICE"] = nil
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
