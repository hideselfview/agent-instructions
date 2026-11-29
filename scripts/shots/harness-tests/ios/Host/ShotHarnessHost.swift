import SwiftUI
import UIKit

@main
enum ShotHarnessHost {
    @MainActor
    static func main() {
        ShotHost.main(scenes, in: PlainLook())
    }

    @MainActor
    static let scenes = [
        ShotScene(id: "ios.harness.form") { ShotStage(Fields()) },
        ShotScene(id: "ios.harness.alert") { ShotStage(Fields(alert: true)) },
        ShotScene(id: "ios.harness.broken") { throw Broken() },
        ShotScene(id: "ios.component.harness-label", frame: .component) {
            ShotStage(Text("Label").padding(12).background(Color.yellow))
        },
        ShotScene(id: "ios.component.harness-wide", frame: .component) {
            ShotStage(Text("Wide"))
        },
    ]
}

struct Fields: View {
    var alert = false

    var body: some View {
        VStack(spacing: 12) {
            Text("Hello")
            Button("Press") {}
            Toggle("Wi-Fi", isOn: .constant(true))
            SecureField("Password", text: .constant("abc"))
        }
        .padding()
        .alert("Delete?", isPresented: .constant(alert)) {
            Button("Delete", role: .destructive) {}
            Button("Cancel", role: .cancel) {}
        }
    }
}

struct Broken: Error, CustomStringConvertible {
    var description: String { "the scene's fixture failed" }
}

@MainActor
struct PlainLook: ShotLook {
    func dress(_ view: AnyView, framedAs frame: ShotFrame) -> any ShotDressing {
        Dressing(rootView: view)
    }

    struct Dressing: ShotDressing {
        let rootView: AnyView

        func dress(_ window: UIWindow) {
            window.backgroundColor = .white
            window.overrideUserInterfaceStyle = .light
        }
    }
}
