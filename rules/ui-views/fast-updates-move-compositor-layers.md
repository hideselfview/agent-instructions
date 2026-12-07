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
a second: a transfer's progress, a meter. In bae, the core sends a screen its
data two ways: live queries, which change slowly, and a keyed channel of
high-frequency values. A fast update is a value from that channel. Each one
moves what is already drawn on screen. It never draws again or lays out, except
text whose words changed.

This rule also covers motion that the app can predict from one value, such as a
playing position that moves at a known rate, though no new value arrives for
each frame.

A view's own animation, such as a pane sliding in, a detail opening, a logo that
floats or an illustration that loops, is motion the app can predict too. The
view lays out once, for where the motion ends, and runs the motion as compositor
animations on layers it draws once (step 3): keyframes, a spring
(`CASpringAnimation`) with the motion's own mass, stiffness and damping, or a
loop that repeats while the view shows. A platform with no compositor animation
drives it as the ladder says for that case, moving layers and laying out
nothing. A frame callback that lays out on each frame drives the motion only
when each frame needs a new layout: content that reflows at each size, such as a
live window resize, or motion that follows a gesture.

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

Motion that the app can predict takes step 3. Steps 1 and 2 are for values that
the app cannot predict, such as a transfer's bytes or a meter's level, and each
such update takes the highest of the two that it can:

1. Move a layer that is already drawn. Set a property the compositor applies by
   itself: an offset or translation, a scale, an opacity or a clip.
2. Change a parameter of a shape the compositor draws by itself, such as how
   much of a stroke it draws, or the size of a plain filled rectangle with
   rounded corners.
3. Give the compositor a timed animation for motion the app can predict, such as
   a playing position, and replace the animation only when the value leaves it.
   The app then does nothing on each frame.

A platform may have no animation that the compositor runs by itself, such as for
an Android View. There the view moves the layer as step 1 does, only on a frame
where the layer reaches a new pixel: it asks for one frame callback at the time
of the next pixel, and for none while the value stands.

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

### Drawing again on each frame

This section covers every view that changes on each frame: a fast update, a
view's own animation that a frame callback drives, and a view that follows a
value the window makes, such as a scroll offset.

A view may draw itself again on each frame when its drawing is small: a line of
text at a new size, a short label, or a few plain shapes. A heading whose title
shrinks as its page scrolls is such a view. Drawing that little takes the main
thread a small part of a frame, and splitting it into layers adds code for no
difference the person sees.

A view whose drawing is large draws its parts once, each into its own layer, and
on each frame moves, turns, scales or fades those layers. A drawing is large
when it has many parts, draws images, or fills much of the window: an
illustration of many parts, redrawn on each frame, keeps the main thread busy
for most of each frame and drops frames.

Either way, a view that draws again on each frame draws only itself and changes
no frame, constraint or intrinsic size, so nothing around it lays out.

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
  - For motion at a known rate, add one linear `CABasicAnimation` of the layer's
    width or position, and remove it when the value stands.
  - Never set `needsDisplay` or run `draw(_:)` per frame, and never change a
    view's frame, constraints or intrinsic size per frame.
- Android:
  - Set a View's `translationX`/`translationY`, `scaleX`/`scaleY` or `alpha`:
    they change its render node and record nothing again.
  - In Compose, read the value inside `Modifier.graphicsLayer { … }`, which runs
    only the layer block again: no recomposition, layout or drawing.
  - A size change runs layout here, so a progress fill is a full-width rounded
    fill moved with `translationX` inside a parent that clips it.
  - For motion at a known rate, ask for the frame of the next device pixel with
    `Choreographer.postFrameCallbackDelayed`.
  - For a scripted animation that repeats, such as a looping strip or a floating
    logo, use an `AnimatedVectorDrawable`, which Android's render thread plays
    with no frame callback in the app.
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
- A display link or a frame callback that runs on every frame to move a value
  that the app can predict.
- A view that redraws a large drawing on each frame, such as an illustration of
  many parts or images drawn in `draw(_:)`, `onDraw` or a canvas from a display
  link or a frame callback.
- A display link or a frame callback that drives a view's own scripted
  animation, such as a looping illustration or a floating logo.
- A display link or a frame callback that drives a view's own motion whose
  content could lay out once for where the motion ends, such as a pane that
  slides.
- A fast update drawn by a toolkit control that draws through its own code, such
  as `NSSlider`, `NSProgressIndicator` or `UISlider`.
- Text formatted on every frame from a value whose shown words change less
  often, such as a clock formatted from a position in milliseconds.
- A label whose size follows its words, set by a fast update or by a value that
  ticks over time.
- A label of a toolkit's own label class that shows a value which ticks over
  time.
