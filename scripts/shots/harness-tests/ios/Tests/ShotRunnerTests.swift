import XCTest

@MainActor
final class ShotRunnerTests: XCTestCase {
    private var out: URL!
    private var boardSizes: URL!

    override func setUp() async throws {
        out = FileManager.default.temporaryDirectory
            .appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(
            at: out,
            withIntermediateDirectories: true
        )
        boardSizes = out.appendingPathComponent("board-sizes.json")
        try Data(
            #"""
            {"ios.component.harness-label": {"width": 120, "height": 44},
             "ios.component.harness-wide": {"width": 842, "height": 44},
             "ios.harness.tall": {"width": 402, "height": 1200}}
            """#
            .utf8
        )
        .write(to: boardSizes)
    }

    private func capture(_ select: String) throws {
        let environment = [
            "BUILDS_SHOTS_OUT": out.path,
            "BUILDS_SHOTS_BOARD_SIZES": boardSizes.path,
            "BUILDS_SHOTS_SELECT": select,
        ]
        try ShotRunner.capture(XCUIApplication(), environment: environment)
    }

    private func written() throws -> [String] {
        try FileManager.default.contentsOfDirectory(atPath: out.path)
            .filter { $0.hasSuffix("@ios.png") }
            .map { String($0.dropLast("@ios.png".count)) }
            .sorted()
    }

    private func list(_ id: String) throws -> List {
        try JSONDecoder()
            .decode(
                List.self,
                from: Data(
                    contentsOf: out.appendingPathComponent("\(id)@ios.json")
                )
            )
    }

    private func picture(_ id: String) throws -> CGSize {
        let image = try XCTUnwrap(
            UIImage(
                contentsOfFile: out.appendingPathComponent("\(id)@ios.png")
                    .path
            )
        )
        return CGSize(
            width: image.size.width * image.scale,
            height: image.size.height * image.scale
        )
    }

    /// The red, green and blue of the pixel of `image` at `x`, `y`, from
    /// its top-left.
    private func pixel(of image: CGImage, x: Int, y: Int) throws -> [UInt8] {
        var rgba = [UInt8](repeating: 0, count: 4)
        let context = try XCTUnwrap(
            CGContext(
                data: &rgba,
                width: 1,
                height: 1,
                bitsPerComponent: 8,
                bytesPerRow: 4,
                space: CGColorSpaceCreateDeviceRGB(),
                bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
            )
        )
        context.draw(
            image,
            in: CGRect(
                x: -x,
                y: y - image.height + 1,
                width: image.width,
                height: image.height
            )
        )
        return Array(rgba.prefix(3))
    }

    func testAScreenListsEachElementInsideTheScreen() throws {
        try capture("=ios.harness.form")
        let list = try list("ios.harness.form")
        XCTAssertEqual(list.platform, "ios")
        XCTAssertEqual(list.scale, 3)
        XCTAssertEqual(
            try picture("ios.harness.form"),
            CGSize(
                width: list.size.width * 3,
                height: list.size.height * 3
            )
        )
        let named = list.elements.filter {
            $0.label != nil || $0.placeholder != nil
        }
        XCTAssertEqual(
            named.map(\.summary),
            [
                "text Hello -",
                "button Press -",
                "toggle Wi-Fi on",
                "field Password \u{2022}\u{2022}\u{2022}",
            ]
        )
        let screen = CGRect(
            x: 0,
            y: 0,
            width: list.size.width,
            height: list.size.height
        )
        for element in named {
            XCTAssertTrue(screen.contains(element.bounds.rect), element.summary)
        }
        let toggle = try XCTUnwrap(
            list.elements.firstIndex { $0.role == "toggle" }
        )
        XCTAssertFalse(
            list.elements.contains { $0.parent == toggle },
            "VoiceOver reaches the toggle as one element"
        )
    }

    func testAControlIsListedWithoutTheGlyphsAndTextsItDraws() throws {
        try capture("=ios.harness.glyphs")
        let list = try list("ios.harness.glyphs")
        let named = list.elements.filter { $0.label != nil }
        XCTAssertEqual(
            named.map(\.summary).filter { !$0.hasPrefix("other ") },
            ["button Back -", "button Storage -"]
        )
    }

    func testASegmentedPickersChoicesAreRadiosSelectedWhileChosen() throws {
        try capture("=ios.harness.segments")
        let list = try list("ios.harness.segments")
        let choices = list.elements.filter { $0.label != nil }
            .filter { !$0.summary.hasPrefix("other ") }
        XCTAssertEqual(
            choices.map { "\($0.summary) \($0.selected == true)" },
            ["radio Albums - true", "radio Tracks - false"]
        )
    }

    func testAProgressBarsValueIsAWholePercentWithNoSign() throws {
        try capture("=ios.harness.progress")
        let list = try list("ios.harness.progress")
        XCTAssertEqual(
            list.elements.filter { $0.role == "progress" }
                .map { "\($0.native) \($0.value ?? "-")" },
            ["ProgressIndicator 45"]
        )
    }

    func testASpinnerHasNoValue() throws {
        try capture("=ios.harness.spinner")
        let list = try list("ios.harness.spinner")
        XCTAssertEqual(
            list.elements.filter { $0.role == "progress" }
                .map { "\($0.native) \($0.value ?? "-")" },
            ["ActivityIndicator -"]
        )
    }

    func testACaptureTakesEverySelectedScene() throws {
        try capture("=ios.harness.form,=ios.harness.alert,=ios.harness.glyphs")
        XCTAssertEqual(
            try written(),
            ["ios.harness.alert", "ios.harness.form", "ios.harness.glyphs"]
        )
    }

    func testACaptureXcodebuildStartedAgainFailsNamingTheSceneItWasOn()
        throws
    {
        try Data("ios.harness.alert".utf8)
            .write(to: out.appendingPathComponent(ShotRunner.progressFile))
        XCTAssertThrowsError(try capture("=ios.harness.form")) { error in
            XCTAssertTrue(
                "\(error)".contains("while it shot scene ios.harness.alert"),
                "\(error)"
            )
        }
        XCTAssertEqual(try written(), [])
    }

    func testACaptureLeavesNoProgressFile() throws {
        try capture("=ios.harness.form")
        XCTAssertFalse(
            FileManager.default.fileExists(
                atPath: out.appendingPathComponent(ShotRunner.progressFile)
                    .path
            )
        )
    }

    func testASceneThatTapsShootsWhatTheTapOpens() throws {
        try capture("=ios.harness.menu")
        let list = try list("ios.harness.menu")
        let labels = list.elements.compactMap(\.label)
        XCTAssertTrue(labels.contains("Albums"), "\(labels)")
        XCTAssertTrue(labels.contains("Tracks"), "\(labels)")
        // The menu's material is one box, which holds both rows.
        XCTAssertEqual(list.materials.count, 1, "\(list.materials)")
        let menu = try XCTUnwrap(list.materials.first)
        for row in list.elements
        where ["Albums", "Tracks"].contains(row.label) {
            XCTAssertGreaterThanOrEqual(row.bounds.y, menu.y)
            XCTAssertLessThanOrEqual(
                row.bounds.y + row.bounds.height,
                menu.y + menu.height
            )
        }
    }

    func testASceneThatTapsInTurnShootsWhatTheLastTapOpens() throws {
        try capture("=ios.harness.menu-sheet")
        let labels = try list("ios.harness.menu-sheet").elements
            .compactMap(\.label)
        XCTAssertTrue(labels.contains("Album details"), "\(labels)")
        XCTAssertFalse(labels.contains("Tracks"), "\(labels)")
    }

    func testATapThatFindsNoElementFailsNamingWhichTap() throws {
        XCTAssertThrowsError(try capture("=ios.harness-taps.missing")) {
            error in
            XCTAssertTrue(
                "\(error)"
                    .contains(
                        "ios.harness-taps.missing: tap 2 of scene "
                            + "ios.harness-taps.missing (Missing) finds 0 "
                    ),
                "\(error)"
            )
        }
    }

    func testAViewHiddenFromVoiceOverIsLeftOut() throws {
        try capture("=ios.harness.hidden")
        let list = try list("ios.harness.hidden")
        XCTAssertEqual(
            list.elements.filter { $0.role != "other" }.map(\.summary),
            ["field Name -", "text Albums -", "text Tracks -"]
        )
        XCTAssertFalse(
            list.elements.contains { $0.bounds.height <= 1 },
            "\(list.elements.map(\.summary))"
        )
    }

    func testTheSystemKeyboardIsLeftOut() throws {
        let host = XCUIApplication()
        host.launchEnvironment = [
            "BUILDS_SHOTS_OUT": out.path,
            "BUILDS_SHOTS_BOARD_SIZES": boardSizes.path,
            "BUILDS_SHOTS_SELECT": "=ios.harness.keyboard",
        ]
        host.launch()
        XCTAssertTrue(
            host.descendants(matching: .any)[ShotLaunch.listed]
                .waitForExistence(timeout: HangGuard.seconds)
        )
        ShotRunner.next()
        XCTAssertTrue(
            host.keyboards.firstMatch.waitForExistence(timeout: 10),
            "the scene shows the system keyboard"
        )
        host.terminate()
        try capture("=ios.harness.keyboard")
        let list = try list("ios.harness.keyboard")
        XCTAssertEqual(
            list.elements.filter { $0.label != nil || $0.placeholder != nil }
                .map(\.role),
            ["field"]
        )
        XCTAssertFalse(list.elements.contains { $0.native == "Keyboard" })
    }

    /// A focused field's caret blinks, so two shots of one screen would
    /// differ where it shows: the shot draws the field with no caret, as a
    /// board does.
    func testAFocusedFieldIsShotWithNoCaret() throws {
        try capture("=ios.harness.caret")
        let list = try list("ios.harness.caret")
        let field = try XCTUnwrap(list.elements.first { $0.role == "field" })
        let image = try XCTUnwrap(
            UIImage(
                contentsOfFile:
                    out.appendingPathComponent(
                        "ios.harness.caret@ios.png"
                    )
                    .path
            )?
            .cgImage
        )
        // The picture drawn once into bytes of its own, read pixel by pixel.
        let width = image.width
        let height = image.height
        var rgba = [UInt8](repeating: 0, count: width * height * 4)
        let context = try XCTUnwrap(
            CGContext(
                data: &rgba,
                width: width,
                height: height,
                bitsPerComponent: 8,
                bytesPerRow: width * 4,
                space: CGColorSpaceCreateDeviceRGB(),
                bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
            )
        )
        context.draw(
            image,
            in: CGRect(x: 0, y: 0, width: width, height: height)
        )
        var marked: [String] = []
        let box = field.bounds.rect
        for x in Int(box.minX * 3)..<Int(box.maxX * 3) {
            for y in Int(box.minY * 3)..<Int(box.maxY * 3) {
                // The bytes run from the picture's top row down.
                let start = (y * width + x) * 4
                let rgb = Array(rgba[start..<start + 3])
                if rgb.contains(where: { $0 < 250 }) {
                    marked.append("\(x),\(y): \(rgb)")
                }
            }
        }
        XCTAssertEqual(marked.count, 0, "\(marked.prefix(5))")
    }

    func testTheKeyboardOfAScenesFieldIsDownInTheNextScenesShot() throws {
        try capture("=ios.harness.keyboard,=ios.harness.segments")
        let image = try XCTUnwrap(
            UIImage(
                contentsOfFile:
                    out.appendingPathComponent(
                        "ios.harness.segments@ios.png"
                    )
                    .path
            )?
            .cgImage
        )
        // Where the keyboard shows, above the home indicator: the look's
        // white background once the keyboard is down.
        XCTAssertEqual(
            try pixel(of: image, x: image.width / 2, y: image.height - 450),
            [255, 255, 255]
        )
    }

    func testAScenesShotHoldsNothingOfWhatTheSceneBeforeItOpened() throws {
        try capture("=ios.harness.menu,=ios.harness.menu-sheet")
        let labels = try list("ios.harness.menu-sheet").elements
            .compactMap(\.label)
        XCTAssertTrue(labels.contains("Album details"), "\(labels)")
        XCTAssertFalse(labels.contains("Albums"), "\(labels)")
    }

    func testTheSceneAfterATapThatFindsNoElementIsShot() throws {
        XCTAssertThrowsError(
            try capture("=ios.harness-taps.missing,=ios.harness.hidden")
        ) { error in
            XCTAssertEqual(
                (error as? ShotRunner.Failed)?.failures.count,
                1,
                "\(error)"
            )
        }
        XCTAssertNoThrow(try list("ios.harness.hidden"))
    }

    func testTheScenesAfterOneThatCrashesTheHostAreShot() throws {
        // XCTest records the host's crash as an issue of its own, after the
        // capture has gone on, as it does in an app's capture, whose test
        // fails with it.
        let crash = XCTExpectedFailure.Options()
        crash.issueMatcher = { $0.compactDescription.hasSuffix(" crashed") }
        XCTExpectFailure(
            "the scene crashes the shots host app",
            options: crash
        )
        XCTAssertThrowsError(try capture("ios.harness-crash.")) { error in
            let failures = (error as? ShotRunner.Failed)?.failures ?? []
            XCTAssertEqual(failures.count, 1, "\(error)")
            XCTAssertTrue(
                failures.first?.hasPrefix("ios.harness-crash.crash: ")
                    == true,
                "\(error)"
            )
        }
        XCTAssertNoThrow(try list("ios.harness-crash.after"))
    }

    func testAnAlertHidesTheScreenUnderIt() throws {
        try capture("=ios.harness.alert")
        let list = try list("ios.harness.alert")
        let named = list.elements.filter { $0.label != nil }
        XCTAssertTrue(named.contains { $0.native == "Alert" })
        XCTAssertTrue(named.contains { $0.summary == "text Delete? -" })
        XCTAssertTrue(named.contains { $0.summary == "button Cancel -" })
        XCTAssertTrue(named.contains { $0.summary == "button Delete -" })
        XCTAssertFalse(named.contains { $0.label == "Hello" })
        XCTAssertFalse(
            named.contains { $0.label?.contains("scroll bar") == true }
        )
    }

    func testAComponentIsCutToItsBoardSize() throws {
        try capture("=ios.component.harness-label")
        let list = try list("ios.component.harness-label")
        XCTAssertEqual(list.size, List.Size(width: 120, height: 44))
        XCTAssertEqual(
            try picture("ios.component.harness-label"),
            CGSize(width: 360, height: 132)
        )
        let label = try XCTUnwrap(list.elements.first { $0.label == "Label" })
        XCTAssertEqual(label.role, "text")
        XCTAssertTrue(
            CGRect(x: 0, y: 0, width: 120, height: 44)
                .contains(label.bounds.rect)
        )
    }

    func testAComponentWiderThanTheScreenFailsItsSceneByName() throws {
        XCTAssertThrowsError(try capture("ios.component.")) { error in
            let failures = (error as? ShotRunner.Failed)?.failures ?? []
            XCTAssertEqual(failures.count, 1, "\(error)")
            let failure = failures.first ?? ""
            XCTAssertTrue(
                failure.hasPrefix("ios.component.harness-wide: ")
                    && failure.contains("842x44")
                    && failure.contains("than the screen"),
                failure
            )
        }
        XCTAssertNoThrow(try list("ios.component.harness-label"))
        XCTAssertFalse(
            FileManager.default.fileExists(
                atPath:
                    out.appendingPathComponent(
                        "ios.component.harness-wide@ios.png"
                    )
                    .path
            )
        )
    }

    func testAScreenWhoseBoardIsTallerThanTheScreenListsWhatIsBelowIt() throws {
        try capture("=ios.harness.tall")
        let list = try list("ios.harness.tall")
        XCTAssertEqual(list.size.height, 1200)
        XCTAssertEqual(
            try picture("ios.harness.tall"),
            CGSize(width: list.size.width * 3, height: 1200 * 3)
        )
        let bottom = try XCTUnwrap(list.elements.first { $0.label == "Bottom" })
        XCTAssertGreaterThan(bottom.bounds.y, 1000)
    }

    func testARowScrolledUnderAPlayerIsLeftOut() throws {
        try capture("=ios.harness.under-player")
        let list = try list("ios.harness.under-player")
        let player = try XCTUnwrap(list.elements.first { $0.label == "Player" })
        let rows = list.elements.filter { $0.label?.hasPrefix("Row ") == true }
        XCTAssertFalse(rows.isEmpty)
        for row in rows {
            XCTAssertLessThan(row.bounds.y, player.bounds.y, row.summary)
        }
    }

    func testAFailedSceneFailsTheCaptureAfterTheOthers() throws {
        XCTAssertThrowsError(try capture("ios.harness.")) { error in
            let failed = error as? ShotRunner.Failed
            XCTAssertEqual(failed?.failures.count, 1)
            XCTAssertTrue(
                failed?.failures.first?
                    .hasPrefix("ios.harness.broken: ") == true,
                "\(error)"
            )
        }
        XCTAssertNoThrow(try list("ios.harness.form"))
        XCTAssertNoThrow(try list("ios.harness.alert"))
    }

    func testATreeWithNoWindowOfTheSceneFails() {
        let tree = Snapshot(
            elementType: .application,
            children: [Snapshot(elementType: .window, identifier: "other")]
        )
        XCTAssertThrowsError(
            try ShotElementList.read(
                board: "ios.harness.form",
                host: tree,
                frame: CGRect(x: 0, y: 0, width: 100, height: 100),
                marked: ShotLaunch.Frames(),
                scale: 3
            )
        ) { error in
            XCTAssertTrue(
                "\(error)".contains(ShotLaunch.screen),
                "\(error)"
            )
        }
    }

    func testAFrameLineWithAWordThatIsNoNumberFails() {
        XCTAssertEqual(
            try ShotLaunch.frames(from: "1 2 3 4\nmaterial 5 6 7 8"),
            ShotLaunch.Frames(
                reached: [CGRect(x: 1, y: 2, width: 3, height: 4)],
                materials: [CGRect(x: 5, y: 6, width: 7, height: 8)]
            )
        )
        XCTAssertThrowsError(try ShotLaunch.frames(from: "1 2 junk 3 4"))
    }

    func testASelectionThatPicksNoSceneFails() throws {
        XCTAssertThrowsError(try capture("ios.missing.")) { error in
            XCTAssertTrue(
                "\(error)".contains("no scene the run takes starts with"),
                "\(error)"
            )
        }
    }
}

/// The element list as the checker reads it.
private struct List: Decodable {
    let platform: String
    let size: Size
    let scale: Int
    let elements: [Element]
    let materials: [Bounds]

    struct Size: Decodable, Equatable {
        let width: Double
        let height: Double
    }

    struct Element: Decodable {
        let role: String
        let native: String
        let label: String?
        let value: String?
        let placeholder: String?
        let bounds: Bounds
        let selected: Bool?
        let parent: Int?

        var summary: String {
            "\(role) \(label ?? placeholder ?? "-") \(value ?? "-")"
        }
    }

    struct Bounds: Decodable {
        let x: Double
        let y: Double
        let width: Double
        let height: Double

        var rect: CGRect { CGRect(x: x, y: y, width: width, height: height) }
    }
}

/// A node of an accessibility tree that a test builds by hand.
private final class Snapshot: NSObject, XCUIElementSnapshot {
    let elementType: XCUIElement.ElementType
    let identifier: String
    let frame = CGRect(x: 0, y: 0, width: 100, height: 100)
    let value: Any? = nil
    let title = ""
    let label = ""
    let isEnabled = true
    let horizontalSizeClass = XCUIElement.SizeClass.unspecified
    let verticalSizeClass = XCUIElement.SizeClass.unspecified
    let placeholderValue: String? = nil
    let isSelected = false
    let hasFocus = false
    let children: [XCUIElementSnapshot]
    let dictionaryRepresentation: [XCUIElement.AttributeName: Any] = [:]

    init(
        elementType: XCUIElement.ElementType,
        identifier: String = "",
        children: [XCUIElementSnapshot] = []
    ) {
        self.elementType = elementType
        self.identifier = identifier
        self.children = children
    }
}
