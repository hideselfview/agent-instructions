import AppKit
import ScreenCaptureKit

private let logger = ShotLog("ShotRenderer")

/// A scene's window the window server does not show. `capture` turns it into
/// `ShotError.windowNotDrawn` with the state the window server and the
/// displays hold, which only the main actor reads.
struct WindowNotDrawn: Error {
    let sceneId: String
    let frame: CGRect
}

/// A sheet whose shadow the capture lays, and the windows above the sheet,
/// which cover its shadow.
struct SheetShadow: Sendable {
    let sheet: CGWindowID
    let under: [CGWindowID]
}

extension ShotRenderer {
    /// Put `window` wholly on `display`, at the top left of its free area:
    /// the screen capture takes only what is on a display, and would cut off
    /// or refuse a window past a display's edge, or a title bar under the
    /// menu bar.
    ///
    /// AppKit can shrink a titled window that is larger than its display
    /// as it sizes it, so a window whose content is no longer the
    /// scene's size did not fit either, and its capture would draw the scene
    /// at a size its board never has.
    static func place(
        _ window: NSWindow,
        on display: ShotDisplay,
        scene: ShotScene
    ) throws {
        let screen = try display.screen()
        let room = try display.visibleFrame()
        logger.info(
            "The renderer is placing scene \(scene.id), window \(window.windowNumber) with frame \(window.frame), "
                + "on display \(display.id) with frame \(screen.frame) at \(screen.backingScaleFactor)x "
                + "and free area \(room)."
        )
        guard let shown = window.contentView?.frame.size else {
            throw ShotError.noContentView(scene.id)
        }
        guard
            shown == scene.size,
            window.frame.width <= room.width,
            window.frame.height <= room.height
        else {
            throw ShotError.windowTooLarge(
                scene.id,
                content: scene.size,
                window: window.frame.size,
                shown: shown,
                room: room.size
            )
        }
        window.setFrameOrigin(
            NSPoint(x: room.minX, y: room.maxY - window.frame.height)
        )
    }

    /// Orders `window` in. The window is a non-activating panel, key and
    /// main without the app taking the focus from the app that holds it,
    /// unless it is drawn `inactive`, which leaves it neither.
    static func show(_ window: NSWindow, inactive: Bool) {
        if inactive {
            window.orderFront(nil)
        }
        else {
            window.makeKeyAndOrderFront(nil)
            window.makeMain()
        }
    }

    /// Closes each window still up once a scene's own window is closed, and
    /// returns what each was: the scene that left them fails. An alert raised
    /// before its view is in its window hangs from the key window, which a
    /// sheet left up would be, and every capture after it would draw the
    /// alert over that sheet.
    static func closeWindowsLeftUp() -> [String] {
        // A sheet's presentation window can be gone from AppKit's view while
        // the window server still shows it. SwiftUI keeps the window once it
        // is down, so it counts only while one of the two shows it.
        NSApplication.shared.windows
            .filter {
                $0.isVisible
                    || $0.isSheetPresentation && $0.mayBeOnScreen
            }
            .map { stray in
                let described =
                    "\(stray.className) \"\(stray.title)\" with frame "
                    + "\(stray.frame), sheet of "
                    + "\(stray.sheetParent?.title ?? "none")"
                if let parent = stray.sheetParent {
                    parent.endSheet(stray)
                }
                stray.orderOut(nil)
                stray.close()
                return described
            }
    }

    /// Which view holds the keyboard in `window` when the scene is taken, and
    /// which windows are key and main then, so a field that draws focused
    /// and a frame that draws active or inactive are explained by the log.
    static func logFocus(of window: NSWindow, scene: ShotScene) {
        func named(_ window: NSWindow?) -> String {
            window.map { "\($0.className) \($0.windowNumber)" } ?? "none"
        }
        let app = NSApplication.shared
        logger.info(
            "scene \(scene.id) first responder \(String(describing: window.firstResponder)) key \(window.isKeyWindow) "
                + "main \(window.isMainWindow); window \(named(window)), key window \(named(app.keyWindow)), "
                + "main window \(named(app.mainWindow))"
        )
    }

    /// Wait for the window to be main, and for it, its top alert or layer,
    /// or the last sheet hung from that one, to be key, asking for each
    /// again whenever it is lost: AppKit and the window server draw
    /// controls, a title bar and a toolbar as inactive otherwise, which the
    /// app never shows in use. The window and the alert panels over it are
    /// non-activating panels, key while another app holds the focus.
    /// Fails, naming the front app, when the window never becomes key and
    /// main by `deadline`.
    static func becomeKey(
        _ window: NSWindow,
        dressing: any ShotDressing,
        scene: ShotScene,
        by deadline: ContinuousClock.Instant? = nil
    ) async throws {
        let changes = [
            NSWindow.didBecomeKeyNotification,
            NSWindow.didResignKeyNotification,
            NSWindow.didBecomeMainNotification,
            NSWindow.didResignMainNotification,
            NSApplication.didBecomeActiveNotification,
            NSApplication.didResignActiveNotification,
        ]
        .map { Wait.Notice($0, of: nil) }
        do {
            try await Wait.until(notices: changes, by: deadline) {
                if isInUse(window, dressing: dressing) { return true }
                let keyed = keyHolder(of: window, dressing: dressing)
                // The key holder is keyed itself, never through the window:
                // keying a window with a sheet keys the sheet, and an alert
                // hung from the sheet takes the key back as the sheet
                // becomes key.
                if !keyed.isKeyWindow {
                    keyed.makeKeyAndOrderFront(nil)
                }
                else if !window.isMainWindow {
                    giveMain(to: window)
                }
                return false
            }
        }
        catch is Wait.TimedOut {
            logFocus(of: window, scene: scene)
            throw ShotError.windowNotKey(scene.id, focus: .now())
        }
        // Draw the frame as active and hand it to the window server.
        window.displayIfNeeded()
        CATransaction.flush()
    }

    /// Makes `window` main once its key holder is key. When another app
    /// takes the focus, AppKit takes main from the window. When the focus
    /// comes back to a sheet or a panel over the window, AppKit names the
    /// window the app's main window again but leaves it not main, and
    /// `makeMain` then changes nothing. A panel like the scene's window,
    /// which takes main for a moment and never shows, moves main off the
    /// window, so that `makeMain` moves it back.
    private static func giveMain(to window: NSWindow) {
        if NSApplication.shared.mainWindow === window {
            let standIn = ShotPanel(
                contentRect: NSRect(x: 0, y: 0, width: 1, height: 1),
                style: .borderless
            )
            standIn.isReleasedWhenClosed = false
            standIn.makeMain()
            window.makeMain()
            standIn.close()
        }
        else {
            window.makeMain()
        }
    }

    /// The window that holds the key while `window` is shown in use. An
    /// alert over the window holds the key, and the window draws as active
    /// under it: the buttons of an alert whose panel is not key draw as
    /// inactive. A panel with a sheet hands the key to its sheet, and a sheet
    /// with a sheet to that one.
    private static func keyHolder(
        of window: NSWindow,
        dressing: any ShotDressing
    ) -> NSWindow {
        let top = dressing.overlays.last?.panel ?? window
        return top.hungSheets.last ?? top
    }

    /// Whether `window` is main and its key holder is key, as the app's
    /// front window is in use.
    private static func isInUse(
        _ window: NSWindow,
        dressing: any ShotDressing
    ) -> Bool {
        keyHolder(of: window, dressing: dressing).isKeyWindow
            && window.isMainWindow
    }

    /// Hides the carets of `shown` and, for a scene drawn `active`, makes
    /// `window` main and its key holder key (`becomeKey`), and returns once
    /// the display has drawn that with neither lost meanwhile: AppKit can
    /// take main from the window after giving it, such as while the key moves
    /// to a panel over it, and the window then draws its frame inactive.
    static func drawFocus(
        of window: NSWindow,
        shown: [NSWindow],
        dressing: any ShotDressing,
        active: Bool,
        scene: ShotScene
    ) async throws {
        guard let view = window.contentView else {
            throw ShotError.noContentView(scene.id)
        }
        let end = HangGuard.end(by: nil)
        while true {
            if active {
                try await becomeKey(
                    window,
                    dressing: dressing,
                    scene: scene,
                    by: end
                )
            }
            try await hideCarets(in: shown, scene: scene)
            // The window server shows what AppKit drew at the display's next
            // frame, which the second frame follows.
            try await Wait.frames(2, of: view, by: end)
            if !active || isInUse(window, dressing: dressing) { return }
        }
    }

    /// The panels the app puts over the window, once each is shown, as the
    /// app puts an alert up: a clear panel of its own over the window, which
    /// the window server holds apart from the window it sits on.
    static func shownPanels(of dressing: any ShotDressing) async throws
        -> [NSPanel]
    {
        // The app shows an alert when the alert's view appears, a few run
        // loop passes after AppKit orders the window in.
        // An alert is a panel, which hides while its app is not active, as
        // this app never is, so each is kept up.
        try await Wait.until {
            let panels = dressing.overlays.map(\.panel)
            for panel in panels {
                panel.hidesOnDeactivate = false
                if !panel.isVisible { panel.orderFront(nil) }
            }
            return panels.allSatisfy { $0.isVisible }
        }
        return dressing.overlays.map(\.panel)
    }

    /// Wait for the window server to show each of `windows` on the screen,
    /// which it tells AppKit through each window's occlusion state: the
    /// window server lists a window it has not shown yet with an empty frame,
    /// and ScreenCaptureKit refuses a capture sized from that frame.
    /// A sheet that a shown window drawn over it covers whole (`over`, the
    /// windows drawn over each sheet) is occluded by that window, as macOS
    /// marks it, and counts as shown.
    static func shownOnScreen(
        _ windows: [NSWindow],
        over: [ObjectIdentifier: [NSWindow]],
        scene: ShotScene
    ) async throws {
        let changes = windows.map {
            Wait.Notice(NSWindow.didChangeOcclusionStateNotification, of: $0)
        }
        func shown(_ window: NSWindow) -> Bool {
            window.occlusionState.contains(.visible)
                || (over[ObjectIdentifier(window)] ?? [])
                    .contains {
                        $0.occlusionState.contains(.visible)
                            && $0.frame.contains(window.frame)
                    }
        }
        do {
            try await Wait.until(notices: changes) {
                windows.allSatisfy(shown)
            }
        }
        catch is Wait.TimedOut {
            let hidden = windows.first { !shown($0) }
            throw WindowNotDrawn(
                sceneId: scene.id,
                frame: hidden?.frame ?? .zero
            )
        }
    }

    /// Hides the text carets of `windows` (`ShotCaret`), and returns once
    /// the display has drawn them hidden and at rest: the window server
    /// draws a commit at the display's next frame, and the second frame
    /// follows that drawing. AppKit slides a caret to its place as its field
    /// takes the focus, and shows it again as it moves, so the wait ends
    /// only when two frames left every caret hidden where it was.
    static func hideCarets(
        in windows: [NSWindow],
        scene: ShotScene
    ) async throws {
        guard let view = windows.first?.contentView else {
            throw ShotError.noContentView(scene.id)
        }
        let end = HangGuard.end(by: nil)
        var last = ShotCaret.hide(in: windows)
        while !last.frames.isEmpty {
            try await Wait.frames(2, of: view, by: end)
            let now = ShotCaret.hide(in: windows)
            if !now.showed, now.frames == last.frames { return }
            last = now
        }
    }

    /// The pixels of `window` and its overlays once the window server shows
    /// them. A window it does not show fails with what the window server and
    /// the displays hold then.
    static func windowPNG(
        of window: NSWindow,
        panels: [NSPanel],
        dressing: any ShotDressing,
        active: Bool,
        on display: ShotDisplay,
        scene: ShotScene
    ) async throws -> Data {
        let overlays = dressing.overlays.map(\.panel)
        // Each sheet lies under the sheets hung from it and the overlays above
        // the window or overlay it hangs from: the window's sheets under every
        // overlay, an overlay's under the overlays above that one.
        let hung =
            sheets(hungFrom: window, under: overlays)
            + overlays.enumerated()
            .flatMap { index, panel in
                sheets(
                    hungFrom: panel,
                    under: Array(overlays.dropFirst(index + 1))
                )
            }
        let sheets = hung.map(\.sheet)
        let shown = [window] + sheets + overlays
        let drawn = sheets.flatMap(\.drawnWindows)
        func id(_ window: NSWindow) -> CGWindowID {
            CGWindowID(window.windowNumber)
        }
        do {
            // macOS marks a sheet that a window drawn over it covers whole
            // as occluded.
            let over = Dictionary(
                hung.flatMap { entry in
                    entry.sheet.drawnWindows.map {
                        (ObjectIdentifier($0), entry.under)
                    }
                },
                uniquingKeysWith: { _, _ in
                    fatalError("a window is drawn under two sheets")
                }
            )
            try await shownOnScreen(
                [window] + drawn + overlays,
                over: over,
                scene: scene
            )
            try await drawFocus(
                of: window,
                shown: shown,
                dressing: dressing,
                active: active,
                scene: scene
            )
            logFocus(of: window, scene: scene)
            return try await windowPNG(
                id(window),
                sheets: drawn.map(id),
                shadows:
                    hung.filter {
                        $0.sheet.hasShadow && $0.sheet.glassWindows.isEmpty
                    }
                    .map {
                        SheetShadow(
                            sheet: id($0.sheet),
                            under: $0.under.map(id)
                        )
                    },
                overlays: panels.map(id),
                on: display.id,
                sceneId: scene.id
            )
        }
        catch let missing as WindowNotDrawn {
            throw ShotError.windowNotDrawn(
                missing.sceneId,
                missing.frame,
                .read(
                    windowIDs: shown.map { CGWindowID($0.windowNumber) },
                    on: display
                )
            )
        }
    }

    /// The sheets hung from `parent`, each sheet hung from the one before it,
    /// each with the windows the window server draws over it: the sheets hung
    /// after it, as they are drawn, and `overlays`.
    private static func sheets(
        hungFrom parent: NSWindow,
        under overlays: [NSWindow]
    ) -> [(sheet: NSWindow, under: [NSWindow])] {
        let chain = parent.hungSheets
        return chain.enumerated()
            .map { index, sheet in
                (
                    sheet,
                    chain.dropFirst(index + 1).flatMap(\.drawnWindows)
                        + overlays
                )
            }
    }

    /// The window, its sheets, its overlays and theirs as the window server
    /// composes them on the screen, with the shadows of the sheets that cast
    /// one (`shadows`, laid by `ShotSheetShadow`), as PNG bytes: a window's
    /// toolbar draws its controls on glass,
    /// and sheets and alerts are windows of their own. The capture takes what
    /// the screen shows over the parent window's frame.
    /// The window server must already show every one of the windows
    /// on the screen, so it lists each with its frame. A process may capture
    /// its own windows without the screen recording permission.
    /// ScreenCaptureKit's results aren't `Sendable`, so the capture runs and
    /// encodes off the main actor and hands back only the PNG bytes.
    @concurrent
    nonisolated static func windowPNG(
        _ windowID: CGWindowID,
        sheets: [CGWindowID],
        shadows: [SheetShadow],
        overlays: [CGWindowID],
        on displayID: CGDirectDisplayID,
        sceneId: String
    ) async throws -> Data {
        // For a moment after the renderer moves the window, ScreenCaptureKit
        // can list it at its frame from before, and a capture sized from that
        // frame lies off the display, so the capture takes the frame the
        // window server shows the window at. The window server lists the
        // window, which `shownOnScreen` waited for, so a missing frame is a
        // failure.
        guard let shownAt = serverFrame(of: windowID) else {
            throw ShotError.windowNotListed(sceneId)
        }
        let content = try await SCShareableContent.currentProcess
        let over = sheets + overlays
        let held = ([windowID] + over)
            .compactMap { id in
                content.windows.first { $0.windowID == id }
            }
        guard
            let parent = held.first(where: { $0.windowID == windowID }),
            held.count == over.count + 1
        else {
            throw ShotError.windowNotShared(sceneId)
        }
        guard held.allSatisfy({ !$0.frame.isEmpty && $0.isOnScreen }) else {
            throw WindowNotDrawn(sceneId: sceneId, frame: parent.frame)
        }
        guard
            let display = content.displays.first(where: {
                $0.displayID == displayID
            })
        else { throw ShotError.noScreen(sceneId) }
        let filter = SCContentFilter(display: display, including: held)
        let configuration = SCStreamConfiguration()
        configuration.sourceRect = CGRect(
            x: shownAt.minX - display.frame.minX,
            y: shownAt.minY - display.frame.minY,
            width: shownAt.width,
            height: shownAt.height
        )
        configuration.width = Int(shownAt.width) * scale
        configuration.height = Int(shownAt.height) * scale
        configuration.showsCursor = false
        let image = try await SCScreenshotManager.captureImage(
            contentFilter: filter,
            configuration: configuration
        )
        let scaled = try ShotImage.scaled(
            image,
            width: configuration.width,
            height: configuration.height,
            sceneId: sceneId
        )
        var shaded = scaled
        for shadow in shadows {
            shaded = try await ShotSheetShadow.cast(
                by: held.filter { $0.windowID == shadow.sheet },
                under: held.filter { shadow.under.contains($0.windowID) },
                on: shaded,
                of: parent,
                sceneId: sceneId
            )
        }
        let rep = NSBitmapImageRep(cgImage: shaded)
        rep.size = parent.frame.size
        guard let data = rep.representation(using: .png, properties: [:])
        else {
            throw ShotError.pngEncodingFailed(sceneId)
        }
        return data
    }
}

/// The frame the window server shows window `id` at, in its coordinates,
/// which ScreenCaptureKit's are too; nil for a window it does not list.
private func serverFrame(of id: CGWindowID) -> CGRect? {
    let listed =
        CGWindowListCopyWindowInfo([.optionIncludingWindow], id)
        as? [[String: Any]]
    return listed?.first.flatMap(ShotWindowState.entry(from:))?.frame
}

extension NSWindow {
    /// The sheet hung from this window, the sheet hung from that one, and so
    /// on, the top one last.
    fileprivate var hungSheets: [NSWindow] {
        guard let sheet = attachedSheet else { return [] }
        return [sheet] + sheet.hungSheets
    }

    /// The windows the window server shows this one through: a system
    /// alert's sheet only through its glass windows, which draw its face and
    /// its shadow, and any other window itself.
    fileprivate var drawnWindows: [NSWindow] {
        glassWindows.isEmpty ? [self] : glassWindows
    }

    /// The glass windows AppKit draws a system alert's sheet in. The window
    /// server lists the alert's own window as off the screen, and these as
    /// on it. Other windows have none.
    fileprivate var glassWindows: [NSWindow] {
        (childWindows ?? [])
            .filter {
                $0.className.contains("GlassEffectWindow")
            }
    }

    /// SwiftUI's window for a sheet it presents.
    fileprivate var isSheetPresentation: Bool {
        className.contains("SheetPresentationWindow")
    }

    /// Whether the window server shows the window on the screen, or gives no
    /// list that says it does not.
    fileprivate var mayBeOnScreen: Bool {
        // A window with no number was never given to the window server.
        guard windowNumber > 0 else { return false }
        guard
            let listed = CGWindowListCopyWindowInfo(
                [.optionIncludingWindow],
                CGWindowID(windowNumber)
            ) as? [[String: Any]]
        else { return true }
        // The window server leaves the key out for a window that is not on
        // the screen.
        return listed.contains {
            $0[kCGWindowIsOnscreen as String] as? Bool == true
        }
    }
}
