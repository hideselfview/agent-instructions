import AppKit

/// Keeps what the person does at the Mac out of a process that draws shots or
/// runs tests in windows, from its creation until `stop`. Such a process shows
/// its windows key, and a key window takes the keyboard even while the app is
/// not active, so the person's typing, clicks and scrolls would otherwise
/// change a scene or a test's window, or reach the app's menu.
///
/// The HID system stamps every event that comes from a keyboard, mouse or
/// trackpad as its own. Events a test or the harness makes carry no such
/// stamp, whether made as `NSEvent`s or as Quartz events with no source, and
/// pass.
@MainActor
final class PersonInputDrop {
    /// AppKit gave no monitor for the person's events.
    struct NotInstalled: Error, CustomStringConvertible {
        var description: String {
            "AppKit installed no monitor to drop the person's input"
        }
    }

    /// The kinds of event a person's keyboard, mouse or trackpad sends.
    private static let kinds: NSEvent.EventTypeMask = [
        .keyDown, .keyUp, .flagsChanged,
        .leftMouseDown, .leftMouseUp, .leftMouseDragged,
        .rightMouseDown, .rightMouseUp, .rightMouseDragged,
        .otherMouseDown, .otherMouseUp, .otherMouseDragged,
        .mouseMoved, .scrollWheel,
        .magnify, .rotate, .swipe, .smartMagnify, .pressure,
    ]

    private let monitor: Any

    /// Start dropping each of the person's events.
    init() throws {
        guard
            let monitor = NSEvent.addLocalMonitorForEvents(
                matching: Self.kinds,
                handler: { Self.isFromPerson($0) ? nil : $0 }
            )
        else { throw NotInstalled() }
        self.monitor = monitor
    }

    /// Let the person's events through again.
    func stop() {
        NSEvent.removeMonitor(monitor)
    }

    /// Whether the HID system sent `event`, from a keyboard, mouse or
    /// trackpad.
    nonisolated static func isFromPerson(_ event: NSEvent) -> Bool {
        event.cgEvent?.getIntegerValueField(.eventSourceStateID)
            == Int64(CGEventSourceStateID.hidSystemState.rawValue)
    }
}
