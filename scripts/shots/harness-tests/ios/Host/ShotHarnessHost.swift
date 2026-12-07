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
        ShotScene(id: "ios.harness.glyphs") { ShotStage(Glyphs()) },
        ShotScene(id: "ios.harness.keyboard") { ShotStage(Typing()) },
        ShotScene(id: "ios.harness.caret") { ShotStage(Caret()) },
        ShotScene(id: "ios.harness.segments") { ShotStage(Segments()) },
        ShotScene(id: "ios.harness.progress") {
            ShotStage(ProgressView("Joining", value: 0.45).padding())
        },
        ShotScene(id: "ios.harness.menu", taps: "View") {
            ShotStage(ViewMenu())
        },
        ShotScene(id: "ios.harness.menu-sheet", taps: ["View", "Details"]) {
            ShotStage(DetailsMenu())
        },
        ShotScene(id: "ios.harness-taps.missing", taps: ["View", "Missing"]) {
            ShotStage(DetailsMenu())
        },
        ShotScene(id: "ios.harness.hidden") { ShotStage(Hidden()) },
        ShotScene(id: "ios.harness.spinner") {
            ShotStage(ProgressView("Loading").padding())
        },
        ShotScene(id: "ios.harness.under-player") {
            ShotStage(UnderPlayer())
        },
        ShotScene(id: "ios.harness.tall") {
            ShotStage(
                VStack {
                    Text("Top")
                    Spacer()
                    Text("Bottom")
                }
            )
        },
        ShotScene(id: "ios.component.harness-label", frame: .component) {
            ShotStage(Text("Label").padding(12).background(Color.yellow))
        },
        ShotScene(id: "ios.component.harness-wide", frame: .component) {
            ShotStage(Text("Wide"))
        },
        ShotScene(id: "ios.harness-crash.crash") {
            fatalError("the scene crashes the shots host app")
        },
        ShotScene(id: "ios.harness-crash.after") { ShotStage(Fields()) },
    ]
}

/// Rows that scroll under a player drawn over the bottom of their scroll
/// view, as the library's mini player is.
struct UnderPlayer: View {
    var body: some View {
        ZStack(alignment: .bottom) {
            ScrollView {
                VStack(spacing: 0) {
                    ForEach(1...30, id: \.self) { row in
                        Text("Row \(row)").frame(height: 40)
                    }
                }
            }
            Button("Player") {}
                .frame(maxWidth: .infinity, minHeight: 60)
                .background(Color.gray)
                .padding(.bottom, 40)
        }
    }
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

/// A button that draws a glyph beside its words, and one that draws a glyph
/// the view hides from VoiceOver, as a row that opens a screen does.
struct Glyphs: View {
    var body: some View {
        VStack(spacing: 12) {
            Button {
            } label: {
                HStack {
                    Image(systemName: "chevron.backward")
                    Text("Back")
                }
            }
            Button {
            } label: {
                HStack {
                    Text("Storage")
                    Image(systemName: "chevron.forward")
                        .accessibilityHidden(true)
                }
            }
        }
    }
}

/// A field that holds the focus, so the system's keyboard shows.
struct Typing: View {
    @FocusState
    private var focused: Bool

    var body: some View {
        TextField("Name", text: .constant(""))
            .focused($focused)
            .padding()
            .onAppear { focused = true }
    }
}

/// A field with no words and no placeholder in the middle of the screen,
/// above the keyboard, that holds the focus, so it draws only its caret.
struct Caret: View {
    @FocusState
    private var focused: Bool

    var body: some View {
        TextField("", text: .constant(""))
            .focused($focused)
            .frame(width: 200, height: 40)
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .onAppear { focused = true }
    }
}

/// A menu that a tap on its button opens.
/// A menu whose item opens a sheet, which a scene reaches in two taps.
struct DetailsMenu: View {
    @State
    private var details = false

    var body: some View {
        Menu("View") {
            Button("Details") { details = true }
            Button("Tracks") {}
        }
        .padding()
        .sheet(isPresented: $details) { Text("Album details") }
    }
}

struct ViewMenu: View {
    var body: some View {
        Menu("View") {
            Button("Albums") {}
            Button("Tracks") {}
        }
        .padding()
    }
}

/// Views the app hides from VoiceOver: a title beside a field, and a
/// hairline over each row of a list.
struct Hidden: View {
    var body: some View {
        VStack(spacing: 0) {
            HStack {
                Text("Library name").accessibilityHidden(true)
                TextField("Name", text: .constant(""))
            }
            .frame(height: 44)
            ForEach(["Albums", "Tracks"], id: \.self) { row in
                Text(row)
                    .frame(
                        maxWidth: .infinity,
                        minHeight: 44,
                        alignment: .leading
                    )
                    .overlay(alignment: .top) {
                        Rectangle()
                            .fill(Color.gray)
                            .frame(height: 1)
                            .accessibilityHidden(true)
                    }
            }
        }
        .padding()
    }
}

/// A segmented picker of two choices, the first chosen.
struct Segments: View {
    var body: some View {
        Picker("Show", selection: .constant("Albums")) {
            Text("Albums").tag("Albums")
            Text("Tracks").tag("Tracks")
        }
        .pickerStyle(.segmented)
        .padding()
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
