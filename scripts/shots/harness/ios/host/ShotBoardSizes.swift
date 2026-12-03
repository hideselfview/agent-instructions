import CoreGraphics
import Foundation

/// The size of each scene's board, in points: a screen's frame on the canvas,
/// or for a component the box of what the preview row's cell holds, which `builds shots` measures and writes as
/// `board-sizes.json` before the capture starts, naming the file in
/// `BUILDS_SHOTS_BOARD_SIZES`.
struct ShotBoardSizes {
    private struct Entry: Decodable {
        let width: Double
        let height: Double
    }

    private let sizes: [String: CGSize]

    /// The sizes the file at `url` lists.
    init(contentsOf url: URL) throws {
        sizes = try JSONDecoder()
            .decode([String: Entry].self, from: Data(contentsOf: url))
            .mapValues { CGSize(width: $0.width, height: $0.height) }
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
