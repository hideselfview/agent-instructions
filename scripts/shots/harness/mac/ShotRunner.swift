import Foundation

/// Takes an app's shots: each selected scene drawn once in the app's look and
/// written as `<board>@macos.png`, with the elements its view lists beside it
/// as `<board>@macos.json`. An app's shots test calls `capture` with its
/// scenes and its look.
@MainActor
enum ShotRunner {
    /// The scenes that failed to render, encode or write, each with why.
    struct Failed: Error, CustomStringConvertible {
        let failures: [String]

        var description: String {
            "scene capture failed:\n" + failures.joined(separator: "\n")
        }
    }

    /// Captures the scenes of `scenes` that `environment` asks for, in
    /// `look`. Every selected scene is attempted, and any failure fails the
    /// capture with the full list, so a broken scene is never a silent skip.
    /// A capture with scenes shown in their windows adds a shot display of its
    /// own, which no other capture on the Mac draws on while it runs, since a
    /// display worker runs one test at a time.
    /// Nothing the person does at the Mac reaches a scene while it runs.
    static func capture(
        _ scenes: [ShotScene],
        in look: some ShotLook,
        environment: [String: String] = ProcessInfo.processInfo.environment
    ) async throws {
        let request = try ShotRequest(environment)
        try FileManager.default.createDirectory(
            at: request.out,
            withIntermediateDirectories: true
        )
        let selected = try request.selected(of: scenes)
        // A scene's window is key and would take the person's typing.
        let personInput = try PersonInputDrop()
        defer { personInput.stop() }
        let boardSizes = try ShotBoardSizes(request.boardSizes)
        var display: ShotDisplay?
        if selected.contains(where: { $0.frame.isWindow }) {
            display = try await ShotDisplay.add(size: ShotDisplay.size)
        }

        var failures: [String] = []
        for scene in selected {
            do {
                let capture = try await ShotRenderer.render(
                    scene,
                    in: look,
                    boardSizes: boardSizes,
                    on: display
                )
                let url = request.out
                    .appendingPathComponent("\(scene.id)@macos.png")
                try capture.png.write(to: url)
                try capture.elements.json()
                    .write(
                        to: url.deletingPathExtension()
                            .appendingPathExtension("json")
                    )
            }
            catch {
                failures.append("\(scene.id): \(error)")
            }
        }

        guard failures.isEmpty else { throw Failed(failures: failures) }
    }
}

extension ShotFrame {
    fileprivate var isWindow: Bool {
        if case .window = self {
            true
        }
        else {
            false
        }
    }
}
