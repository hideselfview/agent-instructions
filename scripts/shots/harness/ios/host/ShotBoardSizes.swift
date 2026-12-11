import CoreGraphics
import Foundation

/// The size of each scene's board, in points: a screen's frame on the canvas,
/// or for a component the box of what the preview row's cell holds, which `builds shots` measures before the capture starts and passes
/// in `BUILDS_SHOTS_BOARD_SIZES`, as `<scene>@<width>x<height>` entries
/// joined by `;`. Apple's test runner splits a test's environment at commas,
/// so the entries hold none.
struct ShotBoardSizes {
    private let sizes: [String: CGSize]

    /// The sizes `entries` lists.
    init(_ entries: String) throws {
        var sizes: [String: CGSize] = [:]
        for entry in entries.split(separator: ";") {
            let parts = entry.split(separator: "@")
            let size = parts.count == 2 ? parts[1].split(separator: "x") : []
            guard size.count == 2, let width = Double(size[0]),
                let height = Double(size[1])
            else {
                throw ShotError.unreadableBoardSize(String(entry))
            }
            sizes[String(parts[0])] = CGSize(width: width, height: height)
        }
        self.sizes = sizes
    }

    /// The board size of scene `id`, or nil for a scene with no entry.
    func listed(_ id: String) -> CGSize? { sizes[id] }

    /// The board size of component scene `id`; a scene with no entry fails.
    func size(of id: String) throws -> CGSize {
        guard let size = listed(id) else {
            throw ShotError.noBoardSize(id)
        }
        return size
    }
}
