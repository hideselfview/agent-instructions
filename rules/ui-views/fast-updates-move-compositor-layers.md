---
paths:
  - '**/*.swift'
  - '**/*.kt'
  - '**/*.cs'
  - '**/*.axaml'
  - '**/*.tsx'
  - '**/*.js'
blocking: true
---

## Fast updates move layers the compositor already holds

A fast update is a new value that a view receives from outside itself many times
a second: a playback position, a transfer's progress, a meter. In bae, the core
sends a screen its data two ways: live queries, which change slowly, and a keyed
channel of high-frequency values. A fast update is a value from that channel.
Each one moves what is already drawn on screen. It never draws again or lays
out, except text whose words changed.

A view's own animation is not a fast update, and this rule does not cover it:
keyframes or a spring that the view runs, such as a detail opening, a pane
sliding in or a window resizing, lay out as their motion needs.

### Why

A modern UI toolkit draws each part of the screen once into a layer, and a
compositor assembles the layers on the GPU, in its own thread or process. A
change the compositor applies by itself costs the app one property write. A
change that draws again or lays out runs the toolkit's drawing or layout on the
main thread, on every frame, for as long as the value moves.

The model is CSS `transform` and `opacity` set in `requestAnimationFrame`. CSS
`width` is the wrong model: a browser lays the page out and paints it again for
each change of a width.

### The ladder

Each fast update works as high on this ladder as it can:

1. Move a layer that is already drawn. Set a property the compositor applies by
   itself: an offset or translation, a scale, an opacity or a clip.
2. Change a parameter of a shape the compositor draws by itself, such as how
   much of a stroke it draws, or the size of a plain filled rectangle with
   rounded corners.
3. Give the compositor a timed animation for motion it can predict, such as a
   playing position, and correct the animation when the real value arrives. The
   app then does nothing on each frame.

Text is the one exception: a label is set again only when its words change. Its
size does not depend on its words, so new words draw that label again and lay
out nothing. This holds for every label whose text changes over time while
nothing else on screen does, such as a playback clock, a transfer's speed or a
count that ticks, whether or not a fast update sets it. Such a label takes its
size from the widest words it can show, declared once in one shared helper that
every such label uses, and no label sets its own fixed width or overrides its
intrinsic size. A toolkit's own label does not qualify: AppKit's and UIKit's
labels invalidate their intrinsic size whenever their text is set, which lays
out every view above them.

Any other fast update that cannot fit the ladder goes to the person as a
question before it is built.

### On each platform

These are examples of the ladder on each platform, not a complete list.

- macOS and iOS (Core Animation):
  - Set a `CALayer`'s `bounds`, `position`, `transform` or `opacity`. A layer
    the code creates refuses implicit animations from its creation, through a
    delegate whose `action(for:forKey:)` returns `NSNull()`, so no change to it
    needs a transaction around it. A per-change
    `CATransaction.setDisableActions(true)` commits on its own when no
    transaction is open, as in a display-link callback, and sends the render
    server one more message each frame.
  - A layer with only a `backgroundColor` and a `cornerRadius` has no drawing of
    its own: the render server draws it, so a change of its width is rung 2. A
    progress fill is such a layer.
  - Set a `CAShapeLayer`'s `strokeEnd` for a ring or an arc.
  - Never set `needsDisplay` or run `draw(_:)` per frame, and never change a
    view's frame, constraints or intrinsic size per frame.
- Android:
  - Set a View's `translationX`/`translationY`, `scaleX`/`scaleY` or `alpha`:
    they change its render node and record nothing again.
  - In Compose, read the value inside `Modifier.graphicsLayer { … }`, which runs
    only the layer block again: no recomposition, layout or drawing.
  - A size change runs layout here, so a progress fill is a full-width rounded
    fill moved with `translationX` inside a parent that clips it.
  - Never call `invalidate()` or `requestLayout()` per frame.
- Desktop toolkits: set a composition visual's offset, scale or opacity, or the
  control's render transform or opacity, through the toolkit's compositor. A
  canvas that draws each frame, such as a Skia canvas, is drawing again.

### Signs of a violation

- A fast update that sets `needsDisplay`, calls `setNeedsDisplay()`,
  `invalidate()` or `requestLayout()`, or whose view draws the value in
  `draw(_:)` or `onDraw`.
- A fast update that changes a frame, a constraint, an intrinsic size or a
  Compose layout modifier.
- A fast update drawn by a toolkit control that draws through its own code, such
  as `NSSlider`, `NSProgressIndicator` or `UISlider`.
- Text formatted on every frame from a value whose shown words change less
  often, such as a clock formatted from a position in milliseconds.
- A label whose size follows its words, set by a fast update or by a value that
  ticks over time.
- A label of a toolkit's own label class that shows a value which ticks over
  time.
