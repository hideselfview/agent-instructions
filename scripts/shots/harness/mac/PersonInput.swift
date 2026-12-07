import AppKit

/// Keeps what the person does at the Mac out of a process that draws shots or
/// runs tests in windows. Such a process shows its windows key, and a key
/// window takes the keyboard even while the app is not active, so the
/// person's typing, clicks and scrolls would otherwise change a scene or a
/// test's window, or reach the app's menu.
///
/// The HID system stamps every event that comes from a keyboard, mouse or
/// trackpad as its own. Events a test or the harness makes carry no such
/// stamp, whether made as `NSEvent`s or as Quartz events with no source, and
/// pass.
@MainActor
enum PersonInput {
    /// The monitor that drops the person's events, once one is installed.
    private static var monitor: Any?

    /// The kinds of event a person's keyboard, mouse or trackpad sends.
    private static let kinds: NSEvent.EventTypeMask = [
        .keyDown, .keyUp, .flagsChanged,
        .leftMouseDown, .leftMouseUp, .leftMouseDragged,
        .rightMouseDown, .rightMouseUp, .rightMouseDragged,
        .otherMouseDown, .otherMouseUp, .otherMouseDragged,
        .mouseMoved, .scrollWheel,
        .magnify, .rotate, .swipe, .smartMagnify, .pressure,
    ]

    /// Drop each of the person's events from now until the process ends.
    static func ignore() {
        guard monitor == nil else { return }
        monitor = NSEvent.addLocalMonitorForEvents(matching: kinds) { event in
            isFromPerson(event) ? nil : event
        }
    }

    /// Whether the HID system sent `event`, from a keyboard, mouse or
    /// trackpad.
    nonisolated static func isFromPerson(_ event: NSEvent) -> Bool {
        event.cgEvent?.getIntegerValueField(.eventSourceStateID)
            == Int64(CGEventSourceStateID.hidSystemState.rawValue)
    }
}
