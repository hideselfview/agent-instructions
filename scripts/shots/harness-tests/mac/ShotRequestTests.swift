import Foundation
import SwiftUI
import Testing

@testable import ShotHarness

/// Which scenes a run's selection picks.
struct ShotRequestTests {
    @MainActor
    private func picked(_ select: String, of names: [String]) throws -> [String]
    {
        let request = try ShotRequest([
            "TEST_UNDECLARED_OUTPUTS_DIR": "/tmp/out",
            "BUILDS_SHOTS_BOARD_SIZES": "",
            "BUILDS_SHOTS_SELECT": select,
        ])
        let scenes = names.map { name in
            ShotScene(id: name, size: .zero) {
                ShotStage(EmptyView())
            }
        }
        return try request.selected(of: scenes).map(\.id)
    }

    /// An entry with a trailing dot picks the scene of its own name as well
    /// as the scenes under it, so `mac.settings.playback.` takes the scene
    /// `mac.settings.playback`.
    @Test
    @MainActor
    func aDottedEntryPicksTheSceneOfItsOwnName() throws {
        let names = [
            "mac.settings.playback", "mac.settings.playback.speed",
            "mac.settings.playbackx", "mac.settings.library",
        ]
        #expect(
            try picked("mac.settings.playback.", of: names)
                == ["mac.settings.playback", "mac.settings.playback.speed"]
        )
        #expect(
            try picked("mac.settings.play", of: names)
                == [
                    "mac.settings.playback", "mac.settings.playback.speed",
                    "mac.settings.playbackx",
                ]
        )
    }
}
