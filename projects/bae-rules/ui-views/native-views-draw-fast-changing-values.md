---
paths:
  - '**/*.swift'
  - '**/*.kt'
  - '**/*.cs'
  - '**/*.axaml'
blocking: true
---

## Native views draw fast-changing values

Some values change many times a second: the bytes a file upload or download has
moved, transfer rates, meter levels, and a window's size while it resizes. Core
sends the ones it has on keyed streams, not in tables. In every bae app, a view
that the stream sets directly draws them, never the UI framework's observed
state. The window and the views make the others ("Values the window makes").

Observed state (SwiftUI `@Observable` or `@State`, Compose state read in
composition, an Avalonia view-model property behind a binding) reruns the
framework's update on every change: every view that reads the value evaluates,
compares and lays out again on the main thread. A fast upload sends hundreds of
changes a second across every visible row.

Each app splits the work in two: the framework places the view once and gives it
the stream's key, and the view reads the value itself. A new app follows the
same split from its first progress bar.

### What a fast stream carries

A fast stream carries one value per key, the latest one, the way a watch channel
carries it from one part of Rust to another. Each value changes many times a
second, and is one of two kinds:

- A value that lives in Rust's memory, such as how much of a track is buffered
  or a transfer's byte count. Core sends it straight from where it has it to the
  view that draws it.
- A value that Rust computes from such a value together with a live query's
  values, such as an upload's bar. The view draws the value as the stream gives
  it, and adds nothing up.

`reactive-screens-read-plain-live-queries.md` says how core computes such a
value, and what core never writes to a table or puts on a fast stream.

### Drawn once per frame, from the latest value per key

A screen shows at most one value per frame, and a transfer stream sends far more
than that: a fast upload sends about 1,700 changes a second per stream. So the
stream's callback never moves to the main thread with each change:

- The callback writes the latest value per key into a thread-safe store, on the
  thread the value arrives on.
  - Core's stream already merges the changes the reader hasn't taken.
- The native view that draws a key reads that key's latest value on the
  display's frame callback while the key is active.
  - It shows the value if it changed, and stops when the key goes idle.
  - It shows the value by moving layers the compositor already holds, and draws
    text again only when its words change
    (`rules/ui-views/fast-updates-move-compositor-layers.md`).
  - For a value that a view reads on each frame, the display's frame callback
    says when to draw; a timer never stands in for it.
- Only a key that starts or stops reaches the main thread, to start or stop the
  views that draw it.

bae's code for this is `LatestStream` and `FrameFollowing` in BaeKit (with an
`NSView` display link), and their Kotlin versions in `fm.bae.fastvalues` (with
`Choreographer`).

### macOS and iOS

The AppKit or UIKit view reads its key's latest value on each frame of its
display link (`NSView.displayLink`, `CADisplayLink`) and shows it through its
layers: a fill layer's width, a ring's `strokeEnd`, or a label's text when its
words change. It never draws the value in `draw(_:)`. SwiftUI places the view
once through a representable and passes it only the key's source. `updateNSView`
handles configuration (colors, the key the stream is for), never the value.
`TransferRingNSView` follows this pattern.

### Android

A Compose value read during composition recomposes on every change. Show it in a
View (through `AndroidView`) that reads the key's latest value on a
`Choreographer` frame callback while the key is active and sets its children's
`translationX`, `scaleX` or `alpha`, or in a `Modifier.graphicsLayer` block that
reads the value. Never in `Modifier.drawBehind` or `onDraw`, which draw again.

### Windows and Linux

A desktop control reads the key's latest value on its compositor's frame
callback and sets a composition visual's offset, scale or opacity, never binding
it through a view model's change notifications.

### Values the window makes

A window's or pane's size during a live resize, a scroll offset and a motion's
progress also change on every frame, though no stream carries them: AppKit or a
view's own clock makes them. The UI framework never carries them either. No
SwiftUI root, environment value or view input takes one, since each new value
there rebuilds every view under it on every frame. The AppKit view that lays out
by the value reads it where AppKit has it, such as its own bounds or its clip
view's origin, in its own layout pass. On Android and the desktop, no Compose
state read in composition and no view-model property behind a binding carries
such a value, and the View or control that lays out by it reads it in its own
layout pass.

This section is about which code sees the value, not how a view draws it. It
never asks to move layout or a motion to compositor layers or transforms. A view
that lays out by its size keeps laying out on each frame, in AppKit.

### Which values change fast

A fast value that core sends changes more than about once a second while it is
active, and at least one of the values it comes from lives in Rust's memory, not
in a table. Counts of stored rows are state from tables, however often a scan
changes them, and reach the screen through a live query like any other row data.

A playing position is not a fast value, because it moves at a known rate. Core
stores it in a table as a line: a position, the moment playback was there,
whether it moves, and how many seeks playback has taken. Core writes a new line
only when playback leaves the last one, and a live query reads it, so a view
takes the line as it takes other observed state. The view works the position out
from the line:

- It moves the playhead along the line as
  `rules/ui-views/fast-updates-move-compositor-layers.md` says for motion the
  app can predict.
- It changes a clock label's text from a one-shot timer set for the moment the
  shown second changes, and sets no timer while the line stands.

### Signs of a violation

- A store or view-model property that a progress or level stream updates, read
  in a SwiftUI `body`, a composable or a binding.
- A stream or a table write that sends a playing position while it follows its
  line.
- A `Text("\(rate)")` fed from a throughput stream.
- A fast stream that carries a plain query result, with no fast-changing part,
  or a table that core writes several times a second so a screen's query can
  show progress.
- A stream callback that moves to the main thread (`Task { @MainActor in }`,
  `scope.launch(Dispatchers.Main)`) for each value of a fast stream.
