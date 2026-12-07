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
the stream's key, and the stream hands the view each value itself. A new app
follows the same split from its first progress bar.

### What a fast stream carries

A fast stream carries each key's values to the view that draws the key. Each
value changes many times a second in core, and is one of two kinds:

- A value that lives in Rust's memory, such as how much of a track is buffered
  or a transfer's byte count. Core sends it straight from where it has it to the
  view that draws it.
- A value that Rust computes from such a value together with a live query's
  values, such as an upload's bar. The view draws the value as the stream gives
  it, and adds nothing up.

`reactive-screens-read-plain-live-queries.md` says how core computes such a
value, and what core never writes to a table or puts on a fast stream.

### Sent four times a second, and glided between

A screen needs far fewer values than core makes: a fast upload makes about 1,700
changes a second. A bar that moves a few pixels a second looks the same whether
it gets a new value each frame or a few times a second and glides between them.
So:

- Core sends each key's latest value at most 4 times a second, and pushes it to
  the app. A key's first value, its last value (done or failed) and a pause go
  out at once, outside that limit.
- The value reaches the native view that draws the key on the main thread, and
  nothing else: no observed state holds it.
- The view glides from what it shows to the new value over the time until the
  next value is due, a quarter of a second, by moving layers the compositor
  already holds (`rules/ui-views/fast-updates-move-compositor-layers.md`). A
  label sets its new words at once.
- A value made of stretches, such as the buffered parts of a track, glides the
  end of a stretch that grows, and shows a stretch that appears or goes at once.
- No display link or frame callback reads a fast value on every frame.

### macOS and iOS

On each value, the AppKit or UIKit view hands its layer a timed animation from
the layer's presented value to the new one (a fill layer's width, a ring's
`strokeEnd`) and sets the layer's value, so the render server plays the glide
and the app runs nothing per frame. It never draws the value in `draw(_:)`.
SwiftUI places the view once through a representable and passes it only the
key's source. `updateNSView` handles configuration (colors, the key the stream
is for), never the value.

### Android

A Compose value read during composition recomposes on every change. Show it in a
View (through `AndroidView`) that sets its children's `translationX`, `scaleX`
or `alpha`. Android has no animation that its compositor runs by itself, so
during a glide the View asks for a frame callback only at the time its edge
reaches the next pixel (`Choreographer.postFrameCallbackDelayed`), as
`rules/ui-views/fast-updates-move-compositor-layers.md` says for such a
platform. Never in `Modifier.drawBehind` or `onDraw`, which draw again.

### Windows and Linux

A desktop control glides a composition visual's offset, scale or opacity to each
new value with an animation its compositor runs, never binding the value through
a view model's change notifications.

### Values the window makes

A window's or pane's size during a live resize, a scroll offset and a motion's
progress also change on every frame, though no stream carries them: AppKit or a
view's own clock makes them. Such a value never enters the view tree's data,
where view code runs again for each new value. The value may reach only the UI
framework's layout engine, which places views without running their code.

- Banned: the value enters the view tree's data in SwiftUI, so view code runs
  again on every frame. Code puts it in state, an observed object, the
  environment, a view's inputs or a new root view, or a `GeometryReader` closure
  or a geometry callback (`onGeometryChange`, `onScrollGeometryChange`, a
  preference) writes it to state that a `body` reads. The fix moves where the
  code reads the value: to a native view's own layout pass, such as an AppKit
  view that reads its own bounds or its clip view's origin, or to SwiftUI's
  layout engine.
- Allowed until a profile shows a cost: only SwiftUI's layout engine sees the
  value, through a custom `Layout` or a size-relative frame
  (`containerRelativeFrame`), and no view code runs again. Such a layout moves
  to a native view only when a profile of the motion shows that its layout pass
  costs something the person would notice.
- The test that tells the two apart counts how many times view code runs during
  each step of the motion (a resize, a scroll, a drag or a clock frame), waits
  for layout after each step before it takes the next, and counts none.
- On Android and the desktop, a value that composition or a view-model binding
  reads is banned, and a value that only a custom layout's measure or place
  step, or drawing, reads is allowed.

The section says which code sees the value, not how a view draws it. The section
never asks to move layout or a motion to compositor layers or transforms. A view
that lays out by its size keeps laying out on each frame.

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
- A window's size, a scroll offset or a motion's progress that a SwiftUI `body`,
  a composable or a binding reads, through state, the environment, a view's
  inputs or a geometry callback that writes state.
- A fast stream that carries a plain query result, with no fast-changing part,
  or a table that core writes several times a second so a screen's query can
  show progress.
- A fast stream that sends a key more than 4 values a second, apart from its
  first value, its last value and a pause.
- A display link or a frame callback that reads a fast value on every frame.
