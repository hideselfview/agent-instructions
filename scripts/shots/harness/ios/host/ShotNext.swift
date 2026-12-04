import Foundation

/// The host's ear for the UI test's `ShotLaunch.next`, which says the UI
/// test is done with what the host shows. The host listens from the
/// launch's start, so a post that comes before the host waits for it is
/// kept for the wait.
enum ShotNext {
    private static let wake = Wake()

    /// Registers for the notification, once however often it is called.
    private static let listening: Void = CFNotificationCenterAddObserver(
        CFNotificationCenterGetDarwinNotifyCenter(),
        Unmanaged.passUnretained(wake).toOpaque(),
        { _, _, _, _, _ in ShotNext.wake.fire() },
        ShotLaunch.next as CFString,
        nil,
        .deliverImmediately
    )

    /// Starts listening for the notification.
    static func listen() {
        listening
    }

    /// Returns once the UI test has posted `ShotLaunch.next` since the last
    /// return, however long it takes: the UI test reads and writes a shot
    /// at its own pace, and ends the app when it fails.
    static func heard() async {
        await wake.wait()
    }
}
