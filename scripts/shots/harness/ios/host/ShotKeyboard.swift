import Observation
import UIKit

/// Whether the system keyboard is up over the host's windows, from the
/// keyboard's notifications, which a wait reads (`Wait.until`). A scene
/// whose field holds the focus brings the keyboard up, and it goes down once
/// the host takes the scene down; the next scene waits for it to be down,
/// so that its shot holds none of it.
@MainActor
@Observable
final class ShotKeyboard {
    /// Up from when the keyboard starts to show until it starts to hide.
    /// With animations off, the keyboard posts no notification that it
    /// has hidden, and it is off the screen by the next scene's shot.
    private(set) var isUp = false

    @ObservationIgnored
    private var observers: [any NSObjectProtocol] = []

    init() {
        let center = NotificationCenter.default
        let watch = { (name: Notification.Name, up: Bool) in
            center.addObserver(forName: name, object: nil, queue: .main) {
                [weak self] _ in
                MainActor.assumeIsolated { self?.isUp = up }
            }
        }
        observers = [
            watch(UIResponder.keyboardWillShowNotification, true),
            watch(UIResponder.keyboardWillHideNotification, false),
        ]
    }

    /// Returns once the keyboard is down.
    func down() async throws {
        try await Wait.until { !isUp }
    }
}
