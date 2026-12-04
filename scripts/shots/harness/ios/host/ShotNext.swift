import Foundation

/// The host's ear for the UI test's `ShotLaunch.next`, which says the UI
/// test is done with what the host shows. The host hears it from the
/// launch's start to its end, so a post that comes before the host waits
/// for it is kept for the wait.
final class ShotNext: Sendable {
    private let wake = Wake()

    init() {
        CFNotificationCenterAddObserver(
            CFNotificationCenterGetDarwinNotifyCenter(),
            Unmanaged.passUnretained(wake).toOpaque(),
            { _, observer, _, _, _ in
                guard let observer else { return }
                Unmanaged<Wake>.fromOpaque(observer).takeUnretainedValue()
                    .fire()
            },
            ShotLaunch.next as CFString,
            nil,
            .deliverImmediately
        )
    }

    deinit {
        CFNotificationCenterRemoveObserver(
            CFNotificationCenterGetDarwinNotifyCenter(),
            Unmanaged.passUnretained(wake).toOpaque(),
            CFNotificationName(ShotLaunch.next as CFString),
            nil
        )
    }

    /// Returns once the UI test has posted `ShotLaunch.next` since the last
    /// return, however long it takes: the UI test reads and writes a shot
    /// at its own pace, and ends the app when it fails.
    func heard() async {
        await wake.wait()
    }
}
