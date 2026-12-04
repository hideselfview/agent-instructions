import SwiftUI
import UIKit

/// The shots host app: an app target that the app's repo builds only for its
/// shots, which compiles the app's views, its scenes and this harness. The
/// UI test's `ShotRunner` launches it once on each simulator device, and the
/// launch lists the scenes of the device's share, then shows each of them in
/// turn, answering each with its marks (`ShotLaunch`).
///
/// The app's `@main` type calls `ShotHost.main(<scenes>, in: <look>)`. The
/// target's Info.plist declares a scene manifest
/// (`UIApplicationSceneManifest`), which an Info.plist that Xcode generates
/// gets from `INFOPLIST_KEY_UIApplicationSceneManifest_Generation = YES`.
@MainActor
enum ShotHost {
    /// The scenes and look `main` was given.
    fileprivate static var app: (scenes: [ShotScene], look: any ShotLook)?

    /// Runs the shots host app with `scenes` in `look`, until the UI test
    /// ends it.
    static func main(_ scenes: [ShotScene], in look: some ShotLook) -> Never {
        app = (scenes, look)
        let status = UIApplicationMain(
            CommandLine.argc,
            CommandLine.unsafeArgv,
            nil,
            NSStringFromClass(ShotHostDelegate.self)
        )
        exit(status)
    }
}

/// The app delegate, which gives the app's one window scene its delegate.
final class ShotHostDelegate: NSObject, UIApplicationDelegate {
    func application(
        _ application: UIApplication,
        configurationForConnecting session: UISceneSession,
        options: UIScene.ConnectionOptions
    ) -> UISceneConfiguration {
        let configuration = UISceneConfiguration(
            name: nil,
            sessionRole: session.role
        )
        configuration.delegateClass = ShotHostSceneDelegate.self
        return configuration
    }
}

/// The delegate of the app's window scene, which answers the launch on it
/// and keeps the windows of what it shows now.
final class ShotHostSceneDelegate: NSObject, UIWindowSceneDelegate {
    private let shown = ShotWindows()

    func scene(
        _ scene: UIScene,
        willConnectTo session: UISceneSession,
        options: UIScene.ConnectionOptions
    ) {
        guard let windowScene = scene as? UIWindowScene else { return }
        guard let app = ShotHost.app else {
            fatalError("the shots host app runs through ShotHost.main")
        }
        Task { @MainActor in
            await ShotRenderer.run(
                on: windowScene,
                scenes: app.scenes,
                look: app.look,
                environment: ProcessInfo.processInfo.environment,
                keeping: shown
            )
        }
    }
}
