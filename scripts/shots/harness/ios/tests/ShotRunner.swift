import XCTest

/// Takes an app's shots from its UI-testing bundle: each selected scene
/// shown by the shots host app (`ShotHost`), written as `<board>@ios.png`,
/// the screenshot cut to the scene's frame, with the elements the app's
/// accessibility tree lists beside it as `<board>@ios.json`. An app's shots
/// test calls `capture` with its host app.
@MainActor
enum ShotRunner {
    /// The scenes that failed to show, read or write, each with why.
    struct Failed: Error, CustomStringConvertible {
        let failures: [String]

        var description: String {
            "scene capture failed:\n" + failures.joined(separator: "\n")
        }
    }

    /// Captures the scenes of the shots host app `host` that `environment`
    /// asks for. The host lists the scenes the request selects, then shows
    /// each in a launch of its own, so no scene starts from what another
    /// left. Every selected scene is attempted, and any failure fails the
    /// capture with the full list, so a broken scene is never a silent skip.
    static func capture(
        _ host: XCUIApplication,
        environment: [String: String] = ProcessInfo.processInfo.environment
    ) throws {
        let request = try ShotRequest(environment)
        try FileManager.default.createDirectory(
            at: request.out,
            withIntermediateDirectories: true
        )
        host.launchEnvironment = environment.filter {
            $0.key.hasPrefix(ShotLaunch.variablePrefix)
        }
        let listed = try answer(of: host, for: "the list of scenes")
        let selected = listed.label.split(separator: "\n").map(String.init)
        let ids = request.slice?.of(selected) ?? selected

        var failures: [String] = []
        for id in ids {
            do {
                host.launchEnvironment[ShotLaunch.scene] = id
                var mark = try answer(of: host, for: "scene \(id)")
                // Each mark names the tap that follows it, and the host
                // shows the next mark once what the tap opens has settled.
                var number = 0
                while let label = mark.value as? String, !label.isEmpty {
                    number += 1
                    let tap = ShotTap(scene: id, number: number, label: label)
                    try self.tap(tap, in: host, mark: mark)
                    mark = try self.mark(
                        ShotLaunch.opened(after: number),
                        of: host,
                        for: "what \(tap) opens"
                    )
                }
                let url = request.out.appendingPathComponent("\(id)@ios.png")
                let screenshot = XCUIScreen.main.screenshot().image
                let elements = try ShotElementList.read(
                    board: id,
                    host: host.snapshot(),
                    frame: mark.frame,
                    reached: try ShotLaunch.reached(from: mark.label),
                    scale: Int(screenshot.scale)
                )
                try png(of: screenshot, cutTo: mark.frame, scene: id)
                    .write(to: url)
                try elements.json()
                    .write(
                        to: url.deletingPathExtension()
                            .appendingPathExtension("json")
                    )
            }
            catch {
                failures.append("\(id): \(error)")
            }
        }
        host.terminate()
        guard failures.isEmpty else { throw Failed(failures: failures) }
    }

    /// Launches `host` and returns its mark once it shows it ready
    /// (`mark`). `what` names what the launch is for.
    private static func answer(
        of host: XCUIApplication,
        for what: String
    ) throws -> XCUIElement {
        host.launch()
        return try mark(ShotLaunch.ready, of: host, for: what)
    }

    /// The mark `identifier` of `host`, once it shows; throws what the host
    /// says when it shows it failed instead, or when it shows neither
    /// within the hang guard. `what` names what the mark answers.
    private static func mark(
        _ identifier: String,
        of host: XCUIApplication,
        for what: String
    ) throws -> XCUIElement {
        let mark = host.descendants(matching: .any)
            .matching(
                NSPredicate(
                    format: "identifier IN %@",
                    [identifier, ShotLaunch.failed]
                )
            )
            .firstMatch
        guard mark.waitForExistence(timeout: HangGuard.seconds) else {
            throw ShotError.noMark(what)
        }
        guard mark.identifier == identifier else {
            throw ShotError.hostFailed(what, mark.label)
        }
        return mark
    }

    /// Taps the middle of the one element of the scene's element list in
    /// `host`, read at the `mark` the host showed before `tap`, whose label
    /// is the tap's, as a person taps what VoiceOver reads as one element.
    /// Fails when the list holds no such element or several.
    private static func tap(
        _ tap: ShotTap,
        in host: XCUIApplication,
        mark: XCUIElement
    ) throws {
        let frame = mark.frame
        let targets =
            try ShotElementList.elements(
                board: tap.scene,
                host: host.snapshot(),
                frame: frame,
                reached: try ShotLaunch.reached(from: mark.label)
            )
            .filter { $0.label == tap.label }
        guard targets.count == 1, let target = targets.first?.bounds else {
            throw ShotError.tapTarget(tap, targets.count)
        }
        host.coordinate(withNormalizedOffset: .zero)
            .withOffset(
                CGVector(
                    dx: frame.minX + target.x + target.width / 2,
                    dy: frame.minY + target.y + target.height / 2
                )
            )
            .tap()
    }

    /// The pixels of `screenshot` inside `frame`, in points, as PNG bytes.
    private static func png(
        of screenshot: UIImage,
        cutTo frame: CGRect,
        scene: String
    ) throws -> Data {
        let scale = screenshot.scale
        let pixels = CGRect(
            x: frame.minX * scale,
            y: frame.minY * scale,
            width: frame.width * scale,
            height: frame.height * scale
        )
        .integral
        guard let cut = screenshot.cgImage?.cropping(to: pixels),
            let data = UIImage(cgImage: cut, scale: scale, orientation: .up)
                .pngData()
        else {
            throw ShotError.pngEncodingFailed(scene)
        }
        return data
    }
}
