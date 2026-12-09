import AppKit
import SwiftUI
import Testing

@testable import ShotHarness

/// A look that adds nothing to a scene's view or window.
private struct PlainLook: ShotLook {
    func dress(_ view: AnyView, framedAs frame: ShotFrame) -> any ShotDressing {
        PlainDressing(rootView: view)
    }
}

private struct PlainDressing: ShotDressing {
    let rootView: AnyView
    let overlays: [ShotOverlay] = []

    func dress(_ window: NSWindow) {}

    func undress() {}
}

/// The test process as a running background app, which `swift test`'s is
/// not until asked: AppKit lists a new display, and the accessibility API
/// gives a window's tree, only in an app that runs its event loop.
@MainActor
private enum TestApp {
    enum Failure: Error {
        case refusedBackgroundPolicy
    }

    private static var launching: Task<Void, any Error>?

    /// Return once the app runs. The first call starts it.
    static func launch() async throws {
        let task = launching ?? Task { try await start() }
        launching = task
        try await task.value
    }

    private static func start() async throws {
        guard NSApplication.shared.setActivationPolicy(.accessory) else {
            throw Failure.refusedBackgroundPolicy
        }
        await withCheckedContinuation { running in
            // A run loop block, since the event loop never returns: started
            // from the main queue it would hold the queue, and no main-actor
            // work would run again.
            CFRunLoopPerformBlock(
                CFRunLoopGetMain(),
                CFRunLoopMode.commonModes.rawValue
            ) {
                MainActor.assumeIsolated {
                    DispatchQueue.main.async { running.resume() }
                    NSApplication.shared.run()
                }
            }
            CFRunLoopWakeUp(CFRunLoopGetMain())
        }
    }
}

/// The words a test's field holds, which the test reads after its scene.
@MainActor
private final class FieldText {
    var text = ""
}

/// A plain field with no placeholder that takes the focus as it shows and
/// keeps its words in `words`. With no words, it draws only its text caret.
private struct FocusedField: View {
    let words: FieldText

    @FocusState
    private var focused: Bool

    var body: some View {
        TextField(
            "",
            text: Binding(get: { words.text }, set: { words.text = $0 })
        )
        .textFieldStyle(.plain)
        .focused($focused)
        .frame(width: 200)
        .onAppear { focused = true }
    }
}

/// The person's key press at a test's field, then F19, which a field
/// ignores, from a source of the test's own: once F19 arrives, the window
/// server has handed the app the person's key before it.
@MainActor
private final class Typing {
    static let marker: CGKeyCode = 80
    private var sent = false
    var markerArrived = false
    var failure: (any Error)?

    func sendOnce() {
        guard !sent else { return }
        sent = true
        do {
            try press(7, from: CGEventSource(stateID: .hidSystemState))
            try press(Self.marker, from: CGEventSource(stateID: .privateState))
        }
        catch { failure = error }
    }
}

/// Sends a press and release of `key` to this process through the window
/// server, as a keyboard's reach the app, stamped by `source`.
private func press(_ key: CGKeyCode, from source: CGEventSource?) throws {
    for down in [true, false] {
        try #require(
            CGEvent(keyboardEventSource: source, virtualKey: key, keyDown: down)
        )
        .postToPid(getpid())
    }
}

/// Whether a text view below `view` edits, as a focused field's editor does.
@MainActor
private func isEditing(in view: NSView) -> Bool {
    view is NSTextView && view.window?.firstResponder === view
        || view.subviews.contains { isEditing(in: $0) }
}

/// A view that raises a system alert as a sheet on its window once it is in
/// one.
private struct AlertRaising: NSViewRepresentable {
    let title: String

    final class Raiser: NSView {
        var title = ""
        override func viewDidMoveToWindow() {
            guard let window, window.attachedSheet == nil else { return }
            let alert = NSAlert()
            alert.messageText = title
            alert.addButton(withTitle: "OK")
            alert.window.animationBehavior = .none
            alert.beginSheetModal(for: window)
        }
    }

    func makeNSView(context: Context) -> Raiser {
        let view = Raiser()
        view.title = title
        return view
    }

    func updateNSView(_ view: Raiser, context: Context) {}
}

/// An alert an app hangs from a sheet over its window: a borderless panel,
/// a child of the sheet, that takes the key without making the app active,
/// and takes it back whenever the sheet becomes key, as an app keeps the
/// keyboard on its alert.
@MainActor
private final class AlertOverSheet {
    private final class Panel: NSPanel {
        override var canBecomeKey: Bool { true }
    }

    /// The alert's panel and what makes it key as the sheet becomes key,
    /// while the alert is up.
    private struct Raised {
        let panel: NSPanel
        let keepingKey: NSObjectProtocol
    }

    private var raised: Raised?

    var panel: NSPanel? { raised?.panel }

    /// Hangs the alert from `sheet` and makes it key.
    func raise(over sheet: NSWindow) {
        let panel = Panel(
            contentRect: NSRect(x: 0, y: 0, width: 200, height: 100),
            styleMask: [.borderless, .nonactivatingPanel],
            backing: .buffered,
            defer: false
        )
        panel.isReleasedWhenClosed = false
        panel.animationBehavior = .none
        panel.contentView = NSHostingView(rootView: Text("Alert words"))
        let keepingKey = NotificationCenter.default.addObserver(
            forName: NSWindow.didBecomeKeyNotification,
            object: sheet,
            queue: .main
        ) { [weak panel] _ in
            MainActor.assumeIsolated {
                if let panel, panel.isVisible { panel.makeKey() }
            }
        }
        panel.setFrameOrigin(
            NSPoint(
                x: sheet.frame.midX - panel.frame.width / 2,
                y: sheet.frame.maxY - panel.frame.height
            )
        )
        sheet.addChildWindow(panel, ordered: .above)
        panel.makeKeyAndOrderFront(nil)
        raised = Raised(panel: panel, keepingKey: keepingKey)
    }

    /// Takes the alert down.
    func takeDown() {
        guard let raised else { return }
        NotificationCenter.default.removeObserver(raised.keepingKey)
        raised.panel.parent?.removeChildWindow(raised.panel)
        raised.panel.orderOut(nil)
        raised.panel.close()
        self.raised = nil
    }
}

/// A look whose one overlay is an alert hung from a sheet.
private struct AlertOverSheetLook: ShotLook {
    let alert: AlertOverSheet

    func dress(_ view: AnyView, framedAs frame: ShotFrame) -> any ShotDressing {
        AlertOverSheetDressing(rootView: view, alert: alert)
    }
}

private struct AlertOverSheetDressing: ShotDressing {
    let rootView: AnyView
    let alert: AlertOverSheet

    var overlays: [ShotOverlay] {
        alert.panel.map { [ShotOverlay(panel: $0, reading: .last)] } ?? []
    }

    func dress(_ window: NSWindow) {}

    func undress() { alert.takeDown() }
}

/// The view a test's sheet holds, which the test keeps past the scene.
@MainActor
private final class HeldView {
    var view: NSView?
}

private struct HoldingView: NSViewRepresentable {
    let held: HeldView

    func makeNSView(context: Context) -> NSView {
        let view = NSView()
        held.view = view
        return view
    }

    func updateNSView(_ view: NSView, context: Context) {}
}

/// The display the tests draw on: one for the process, so that no test adds a
/// display within milliseconds of another's removal.
@MainActor
private enum TestDisplay {
    private static var adding: Task<ShotDisplay, any Error>?

    static func get() async throws -> ShotDisplay {
        let task =
            adding ?? Task { try await ShotDisplay.add(size: ShotDisplay.size) }
        adding = task
        return try await task.value
    }
}

/// What the harness does with a real window and a real display. The tests run
/// one at a time, since each reads the process's windows.
@MainActor
@Suite(.serialized)
struct ShotDisplayTests {
    init() async throws {
        try await TestApp.launch()
    }

    /// The window server lists a window of this process with its frame and
    /// layer, and `read` finds it by its number.
    @Test
    func readFindsTheWindowServersEntryForAWindowOfThisProcess() async throws {
        let display = try await TestDisplay.get()
        let window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 120, height: 80),
            styleMask: [.borderless],
            backing: .buffered,
            defer: false
        )
        window.animationBehavior = .none
        window.isReleasedWhenClosed = false
        window.orderFront(nil)
        defer { window.close() }
        // The window server lists a window it has not shown yet with an empty
        // frame, which is the failure this state names.
        try await Wait.until(
            notices: [
                Wait.Notice(
                    NSWindow.didChangeOcclusionStateNotification,
                    of: window
                )
            ]
        ) {
            window.occlusionState.contains(.visible)
        }
        let number = CGWindowID(window.windowNumber)
        let state = ShotWindowState.read(
            windowIDs: [number, 0xFFFF_FFF0],
            on: display
        )
        guard case .read(let listings, _) = state.windows else {
            Issue.record("the window server gave no list: \(state)")
            return
        }
        let listed = try #require(listings.first?.entry)
        #expect(listed.id == number)
        #expect(
            listed.frame.size == CGSize(width: 120, height: 80),
            "\(listed)"
        )
        #expect(listings.last?.entry == nil)
        #expect(state.displays.contains { $0.id == display.id })
        #expect(state.holder.contains("owned by this process"))
    }

    /// A titled window lists its title before its content, as VoiceOver reads
    /// it and a board draws it, and leaves out the window's close, minimise
    /// and zoom buttons, which a board hides. The window sits past every
    /// display, so it takes no focus.
    @Test
    func listsATitledWindowsTitleFirstWithoutItsButtons() throws {
        let size = CGSize(width: 400, height: 200)
        let right = NSScreen.screens.map(\.frame.maxX).max() ?? 0
        let window = NSWindow(
            contentRect: NSRect(
                origin: NSPoint(x: right + 1_000, y: 0),
                size: size
            ),
            styleMask: [.titled, .closable, .miniaturizable, .resizable],
            backing: .buffered,
            defer: false
        )
        window.animationBehavior = .none
        window.isReleasedWhenClosed = false
        window.title = "Window Title"
        let body = NSTextField(labelWithString: "Body words")
        body.frame = NSRect(x: 20, y: 20, width: 200, height: 20)
        window.contentView?.addSubview(body)
        window.orderFront(nil)
        defer { window.close() }

        let list = try ShotElementList.read(
            board: "a titled window",
            window: window,
            overlays: [],
            size: size,
            scale: 2
        )
        let json = try #require(String(bytes: try list.json(), encoding: .utf8))
        #expect(
            list.elements.compactMap(\.label) == [
                "Window Title", "Body words",
            ],
            "\(json)"
        )
        #expect(!list.elements.contains { $0.role == "button" }, "\(json)")
        for (index, element) in list.elements.enumerated() {
            if let parent = element.parent {
                #expect(parent < index, "\(json)")
            }
        }
    }

    /// AppKit would shrink the window to fit the shot display; the render
    /// fails instead of capturing the scene narrower than it is.
    @Test
    func aWindowWiderThanTheShotDisplayFails() async throws {
        let display = try await TestDisplay.get()
        await expectOversizedWindowToFail(on: display)
    }

    @Test
    func removingAnotherDisplayKeepsTheShotDisplayAtItsSizeAndScale()
        async throws
    {
        let display = try await TestDisplay.get()
        let otherID: CGDirectDisplayID
        do {
            let other = try await ShotDisplay.add(size: ShotDisplay.size)
            otherID = other.id
            let scene = ShotScene(
                id: "a scene on the display that closes",
                size: CGSize(width: 300, height: 200),
                frame: .window(title: "Shot", titleBar: .hidden)
            ) {
                ShotStage(Color.clear)
            }
            _ = try await render(scene, on: other)
        }
        try await ShotDisplay.waitUntilRemoved(otherID)

        let screen = try display.screen()
        #expect(screen.frame.size == CGSize(width: 1_600, height: 1_200))
        #expect(screen.backingScaleFactor == 2)
        await expectOversizedWindowToFail(on: display)
    }

    /// A scene whose window has a sheet over it leaves no window of its own
    /// up: the next scene's alert, raised before its view is in its window,
    /// would otherwise hang from the sheet left behind.
    @Test
    func aSceneWithASheetLeavesNoWindowUp() async throws {
        let display = try await TestDisplay.get()
        let scene = ShotScene(
            id: "a scene with a sheet",
            size: CGSize(width: 600, height: 400),
            frame: .window(title: "Shot")
        ) {
            ShotStage(
                Color.clear.sheet(isPresented: .constant(true)) {
                    Text("Sheet words").frame(width: 300, height: 120)
                },
                isDrawn: { $0.window?.attachedSheet != nil }
            )
        }
        let before = visibleWindows()
        let capture = try await render(scene, on: display)
        // The list holds the sheet's words, so the sheet was up.
        #expect(
            capture.elements.elements.contains { $0.label == "Sheet words" }
        )
        let left = NSApplication.shared.windows.filter {
            $0.isVisible && !before.contains($0.windowNumber)
        }
        #expect(left.isEmpty, "\(left.map { String(describing: $0.frame) })")
    }

    /// A system alert's sheet, which the window server shows only through
    /// its glass windows, is captured over its window, and leaves no window
    /// up.
    @Test
    func aSceneWithASystemAlertCapturesIt() async throws {
        let display = try await TestDisplay.get()
        let scene = ShotScene(
            id: "a scene with a system alert",
            size: CGSize(width: 600, height: 400),
            frame: .window(title: "Shot")
        ) {
            ShotStage(
                AlertRaising(title: "Alert words"),
                isDrawn: { $0.window?.attachedSheet != nil }
            )
        }
        let before = visibleWindows()
        let capture = try await render(scene, on: display)
        #expect(
            capture.elements.elements.contains { $0.label == "Alert words" }
        )
        let left = NSApplication.shared.windows.filter {
            $0.isVisible && !before.contains($0.windowNumber)
        }
        #expect(left.isEmpty, "\(left.map(\.className))")
    }

    /// An alert hung from a sheet over the scene's window is shot key, over
    /// the window main, as the app's front window draws it in use, even
    /// when another app took the focus as the alert came up, which takes
    /// main from the window. Keying the window hands the key to its sheet,
    /// which hands it on to the alert, and leaves the window without main.
    @Test
    func anAlertOverASheetIsShotKeyOverItsMainWindow() async throws {
        let display = try await TestDisplay.get()
        let alert = AlertOverSheet()
        let scene = ShotScene(
            id: "an alert over a sheet",
            size: CGSize(width: 600, height: 400),
            frame: .window(title: "Shot")
        ) {
            ShotStage(
                Color.clear.sheet(isPresented: .constant(true)) {
                    Text("Sheet words").frame(width: 300, height: 120)
                },
                isDrawn: { host in
                    guard let sheet = host.window?.attachedSheet else {
                        return false
                    }
                    if alert.panel == nil {
                        alert.raise(over: sheet)
                        // Another app takes the focus as the alert comes up.
                        NSApplication.shared.deactivate()
                    }
                    return true
                }
            )
        }
        let capture = try await render(
            scene,
            in: AlertOverSheetLook(alert: alert),
            on: display
        )
        #expect(
            capture.elements.elements.contains { $0.label == "Alert words" }
        )
    }

    /// A sheet's content leaves its window as the scene is torn down: work
    /// the content queued, such as a pop-up it raises over its own window,
    /// would otherwise bring the closed sheet back up over a later scene.
    @Test
    func aTornDownSheetHoldsNoneOfItsContent() async throws {
        let display = try await TestDisplay.get()
        let held = HeldView()
        let scene = ShotScene(
            id: "a scene whose sheet holds a view",
            size: CGSize(width: 600, height: 400),
            frame: .window(title: "Shot")
        ) {
            ShotStage(
                Color.clear.sheet(isPresented: .constant(true)) {
                    HoldingView(held: held).frame(width: 300, height: 120)
                },
                isDrawn: { _ in held.view?.window != nil }
            )
        }
        _ = try await render(scene, on: display)
        let view = try #require(held.view)
        #expect(view.window == nil, "\(String(describing: view.window))")
    }

    /// A shot of a window with a system sheet holds the shadow the window
    /// server draws around the sheet, and neither the dark line it draws just
    /// outside the sheet nor the light one just inside it.
    @Test
    func aSheetCastsItsShadowWithoutTheWindowServersRim() async throws {
        let display = try await TestDisplay.get()
        let behind = Color(.sRGB, white: 128.0 / 255)
        let face = Color(.sRGB, white: 200.0 / 255)
        let scene = ShotScene(
            id: "a sheet over a flat window",
            size: CGSize(width: 600, height: 400),
            frame: .window(title: "Shot", titleBar: .hidden)
        ) {
            ShotStage(
                behind.ignoresSafeArea()
                    .sheet(isPresented: .constant(true)) {
                        face.frame(width: 300, height: 160)
                    },
                isDrawn: { $0.window?.attachedSheet != nil }
            )
        }
        let capture = try await render(scene, on: display)
        let image = try #require(NSBitmapImageRep(data: capture.png))
        func gray(_ x: Int, _ y: Int) -> Int {
            var pixel = [Int](repeating: 0, count: 4)
            image.getPixel(&pixel, atX: x, y: y)
            return pixel[0]
        }
        // The sheet is the one part lighter than the window behind it.
        let middle = image.pixelsWide / 2
        let sheetRows = (0..<image.pixelsHigh).filter { gray(middle, $0) > 170 }
        let top = try #require(sheetRows.first)
        let bottom = try #require(sheetRows.last)
        let row = (top + bottom) / 2
        let sheetColumns = (0..<image.pixelsWide).filter { gray($0, row) > 170 }
        let left = try #require(sheetColumns.first)

        let far = gray(10, row)
        let beside = [1, 2, 4, 8].map { gray(left - $0, row) }
        let below = [1, 2, 4, 8].map { gray(middle, bottom + $0) }
        for edge in [beside, below] {
            #expect(edge.allSatisfy { $0 < far - 3 }, "\(edge) beside \(far)")
            // A rim outside the sheet is far darker than the shadow a few
            // pixels further out.
            #expect(abs(edge[0] - edge[2]) <= 3, "\(edge)")
        }
        // Lower than the sheet is above it, the shadow is darker below.
        #expect(below[3] < gray(middle, top - 8), "\(below)")
        // A rim inside the sheet is lighter than the sheet's face.
        let inside = (0..<6).map { gray(left + $0, row) }
        #expect(
            inside.allSatisfy { abs($0 - gray(middle, row)) <= 2 },
            "\(inside)"
        )
    }

    /// A focused field's text caret blinks, so two captures of one screen
    /// would differ where it shows: a shot draws the field with no caret,
    /// as a board does, whether the scene shows its window or its view.
    @Test(arguments: [true, false])
    func aFocusedFieldIsShotWithNoCaret(window: Bool) async throws {
        let display = try await TestDisplay.get()
        let scene = ShotScene(
            id: "a focused empty field",
            size: CGSize(width: 400, height: 200),
            frame: window ? .window(title: "Shot", titleBar: .hidden) : .content
        ) {
            ShotStage(
                FocusedField(words: FieldText())
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                    .background(Color.white),
                isDrawn: { isEditing(in: $0) }
            )
        }
        let capture = try await render(scene, on: display)
        let image = try #require(NSBitmapImageRep(data: capture.png))
        // The field is 200 pt wide and 16 pt high in the middle of the
        // scene, and draws nothing but its caret.
        let scale = ShotRenderer.scale
        let middleX = image.pixelsWide / 2
        let middleY = image.pixelsHigh / 2
        var marked: [String] = []
        for x in (middleX - 110 * scale)...(middleX + 110 * scale) {
            for y in (middleY - 10 * scale)...(middleY + 10 * scale) {
                var pixel = [Int](repeating: 0, count: 4)
                image.getPixel(&pixel, atX: x, y: y)
                if pixel.prefix(3).contains(where: { $0 < 250 }) {
                    marked.append("\(x),\(y): \(pixel)")
                }
            }
        }
        #expect(marked.isEmpty, "\(marked.prefix(5))")
    }

    /// A text the app marks as a heading is listed as a text with its words
    /// and look, as a board's heading's words are, so the two compare.
    @Test
    func aHeadingTextIsListedAsAText() async throws {
        let display = try await TestDisplay.get()
        let scene = ShotScene(
            id: "a heading",
            size: CGSize(width: 300, height: 100)
        ) {
            ShotStage(
                Text("Works").font(.headline)
                    .accessibilityAddTraits(.isHeader)
            )
        }
        let elements = try await render(scene, on: display).elements.elements
        let heading = try #require(
            elements.first { $0.label == "Works" },
            "\(elements.map { "\($0.role) \($0.native) \($0.label ?? "-")" })"
        )
        #expect(heading.role == "text")
        #expect(heading.text != nil)
    }

    /// A scroll view under a safe-area padding scrolls its rows through the
    /// padding, past its accessibility frame: the list holds each row its
    /// clip shows, and none past the clip.
    @Test
    func aScrollViewListsTheRowsItsClipShows() async throws {
        let display = try await TestDisplay.get()
        let scene = ShotScene(
            id: "rows under a padding",
            size: CGSize(width: 300, height: 200)
        ) {
            ShotStage(
                ScrollView {
                    VStack(spacing: 0) {
                        ForEach(1...20, id: \.self) { row in
                            Text("Row \(row)").frame(height: 20)
                        }
                    }
                    .frame(maxWidth: .infinity)
                }
                .safeAreaPadding(.bottom, 40)
                .frame(width: 300, height: 200)
            )
        }
        let elements = try await render(scene, on: display).elements.elements
        let rows = elements.compactMap(\.label).filter { $0.hasPrefix("Row ") }
        // The frame ends 40 pt above the clip's bottom, so rows 9 and 10 show
        // only through the padding.
        #expect(rows == (1...10).map { "Row \($0)" }, "\(rows)")
    }

    /// The list holds the rows of a scroll view on a sheet, whose window is
    /// the sheet's, placed where the sheet draws them over the scene's
    /// window.
    @Test
    func aSheetsScrollViewListsItsRows() async throws {
        let display = try await TestDisplay.get()
        let scene = ShotScene(
            id: "a sheet with rows",
            size: CGSize(width: 600, height: 400),
            frame: .window(title: "Shot")
        ) {
            ShotStage(
                Color.clear.sheet(isPresented: .constant(true)) {
                    ScrollView {
                        VStack(spacing: 0) {
                            ForEach(1...3, id: \.self) { row in
                                Text("Sheet row \(row)").frame(height: 20)
                            }
                        }
                    }
                    .frame(width: 300, height: 120)
                },
                isDrawn: { $0.window?.attachedSheet != nil }
            )
        }
        let capture = try await render(scene, on: display)
        let rows = capture.elements.elements.compactMap(\.label)
            .filter { $0.hasPrefix("Sheet row ") }
        #expect(rows == ["Sheet row 1", "Sheet row 2", "Sheet row 3"])
        #expect(capture.elements.clips.count == 1)
    }

    /// A window the scene's own teardown leaves up fails the scene that left
    /// it, and is closed, so that no later capture draws it.
    @Test
    func aSceneThatLeavesAWindowUpFails() async throws {
        let display = try await TestDisplay.get()
        let stray = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 120, height: 80),
            styleMask: [.titled],
            backing: .buffered,
            defer: false
        )
        stray.animationBehavior = .none
        stray.isReleasedWhenClosed = false
        stray.title = "Left behind"
        let scene = ShotScene(
            id: "a scene that leaves a window up",
            size: CGSize(width: 300, height: 200),
            frame: .window(title: "Shot")
        ) {
            stray.orderFront(nil)
            return ShotStage(Color.clear)
        }
        let error = await #expect(throws: ShotError.self) {
            try await render(scene, on: display)
        }
        guard case .windowsLeftUp(_, let windows, nil) = error else {
            Issue.record(
                "expected a window left up: \(String(describing: error))"
            )
            return
        }
        #expect(windows.count == 1, "\(windows)")
        #expect(windows.first?.contains("Left behind") == true, "\(windows)")
        #expect(!stray.isVisible)
    }

    /// A display lease that fails to close fails the capture, and the
    /// failures of its scenes stay in the list.
    @Test
    func aFailedLeaseCloseKeepsTheScenesFailures() async throws {
        let display = try await ShotDisplay.add(size: ShotDisplay.sharedSize)
        let folder = FileManager.default.temporaryDirectory
            .appendingPathComponent("lease-close-\(UUID())")
        try FileManager.default.createDirectory(
            at: folder,
            withIntermediateDirectories: true
        )
        defer {
            do { try FileManager.default.removeItem(at: folder) }
            catch { Issue.record("\(folder.path) stays: \(error)") }
        }
        // A lease tool that lends this display and fails as it is released.
        let tool = folder.appendingPathComponent("lease.py")
        try Data(
            """
            import os, sys
            print("\(display.id) 0", flush=True)
            os.close(sys.stdout.fileno())
            sys.stdin.buffer.read()
            sys.exit(3)
            """
            .utf8
        )
        .write(to: tool)
        let sizes = folder.appendingPathComponent("board-sizes.json")
        try Data("{}".utf8).write(to: sizes)
        let tooWide = ShotScene(
            id: "a window wider than its slot",
            size: CGSize(width: ShotDisplay.size.width + 100, height: 300),
            frame: .window(title: "Shot")
        ) {
            ShotStage(Color.clear)
        }
        let error = await #expect(throws: ShotRunner.Failed.self) {
            try await ShotRunner.capture(
                [tooWide],
                in: PlainLook(),
                environment: [
                    "BUILDS_SHOTS_OUT": folder.path,
                    "BUILDS_SHOTS_BOARD_SIZES": sizes.path,
                    "BUILDS_SHOTS_DISPLAY": tool.path,
                ]
            )
        }
        let failures = try #require(error).failures
        #expect(failures.count == 2, "\(failures)")
        #expect(failures.first?.hasPrefix(tooWide.id) == true, "\(failures)")
        #expect(
            failures.last?.contains("exited with status 3") == true,
            "\(failures)"
        )
    }

    /// An event the HID system stamps comes from the person, and one a test
    /// makes, as an `NSEvent` or as a Quartz event with no source, does not.
    @Test
    func onlyTheHIDSystemsEventsComeFromThePerson() throws {
        let hid = CGEventSource(stateID: .hidSystemState)
        let person = try #require(
            CGEvent(keyboardEventSource: hid, virtualKey: 7, keyDown: true)
        )
        let quartz = try #require(
            CGEvent(keyboardEventSource: nil, virtualKey: 7, keyDown: true)
        )
        let made = try #require(
            NSEvent.keyEvent(
                with: .keyDown,
                location: .zero,
                modifierFlags: [],
                timestamp: 0,
                windowNumber: 0,
                context: nil,
                characters: "x",
                charactersIgnoringModifiers: "x",
                isARepeat: false,
                keyCode: 7
            )
        )
        #expect(
            PersonInputDrop.isFromPerson(try #require(NSEvent(cgEvent: person)))
        )
        #expect(
            !PersonInputDrop.isFromPerson(
                try #require(NSEvent(cgEvent: quartz))
            )
        )
        #expect(!PersonInputDrop.isFromPerson(made))
    }

    /// A key the person presses while a scene's field has the focus leaves
    /// the field's words, and the shot's list of what it shows, as they are.
    @Test
    func thePersonsTypingLeavesAFocusedFieldAsItIs() async throws {
        let display = try await TestDisplay.get()
        let personInput = try PersonInputDrop()
        defer { personInput.stop() }
        func scene(
            _ words: FieldText,
            drawn: @escaping @Sendable @MainActor (NSView) -> Bool
        ) -> ShotScene {
            ShotScene(
                id: "a focused field the person types at",
                size: CGSize(width: 400, height: 200),
                frame: .window(title: "Shot", titleBar: .hidden)
            ) {
                ShotStage(
                    FocusedField(words: words)
                        .frame(maxWidth: .infinity, maxHeight: .infinity)
                        .background(Color.white),
                    isDrawn: drawn
                )
            }
        }
        let quiet = try await render(
            scene(FieldText()) { isEditing(in: $0) },
            on: display
        )

        let typing = Typing()
        let watch = NSEvent.addLocalMonitorForEvents(matching: .keyDown) {
            if $0.keyCode == Typing.marker { typing.markerArrived = true }
            return $0
        }
        defer { watch.map(NSEvent.removeMonitor) }
        let words = FieldText()
        let typed = try await render(
            scene(words) { host in
                guard isEditing(in: host) else { return false }
                typing.sendOnce()
                return typing.markerArrived || typing.failure != nil
            },
            on: display
        )

        if let failure = typing.failure { throw failure }
        #expect(words.text.isEmpty, "\(words.text)")
        // A word typed into this plain field shows in no picture the window
        // server takes of it, so the shot's list, which gives the field's
        // value, is what tells the two apart.
        let listed = try #require(
            String(bytes: try typed.elements.json(), encoding: .utf8)
        )
        #expect(
            try typed.elements.json() == (try quiet.elements.json()),
            "\(listed)"
        )
    }

    private func visibleWindows() -> Set<Int> {
        Set(
            NSApplication.shared.windows.filter(\.isVisible)
                .map(\.windowNumber)
        )
    }

    private func expectOversizedWindowToFail(on display: ShotDisplay) async {
        let scene = ShotScene(
            id: "a window wider than the shot display",
            size: CGSize(width: ShotDisplay.size.width + 100, height: 300),
            frame: .window(title: "Shot")
        ) {
            ShotStage(Color.clear)
        }
        let error = await #expect(throws: ShotError.self) {
            try await render(scene, on: display)
        }
        guard case .windowTooLarge = error else {
            Issue.record(
                "expected the window to be too large: \(String(describing: error))"
            )
            return
        }
    }

    /// `scene` captured in `look`, the plain one unless given, on `display`.
    /// No scene here is a component, so the boards' sizes list none.
    private func render(
        _ scene: ShotScene,
        in look: some ShotLook = PlainLook(),
        on display: ShotDisplay
    ) async throws -> ShotRenderer.Capture {
        let sizes = FileManager.default.temporaryDirectory
            .appendingPathComponent("no-board-sizes-\(UUID()).json")
        try Data("{}".utf8).write(to: sizes)
        defer {
            do { try FileManager.default.removeItem(at: sizes) }
            catch { Issue.record("\(sizes.path) stays: \(error)") }
        }
        return try await ShotRenderer.render(
            scene,
            in: look,
            boardSizes: ShotBoardSizes(contentsOf: sizes),
            on: display
        )
    }
}
