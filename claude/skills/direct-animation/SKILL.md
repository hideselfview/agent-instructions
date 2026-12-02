---
name: direct-animation
description: Direct a scripted animation of a product's own UI, such as a website scene that shows the app at work, the way a film is made. Agree the story with the person, then a storyboard of still keyframes, then a beat sheet of named, timed beats, and only then build the motion, on a scratch page where each part plays on a tap and shows its timeline. Use when asked to make, plan, fix or retime an animated scene, demo, walkthrough or explainer of a product's screens.
---

# Direct an animation

A scene is a short animation of the product's real screens, drawn on a web page,
that tells one story: someone uses the product and something good happens to
them. A scene plays once and stops on its last frame.

A scene is made in four stages, and the person agrees each stage before the next
one starts:

1. **Story:** what happens to the viewer, told in a few sentences.
2. **Storyboard:** one still picture for each moment of the story, with no
   motion.
3. **Beats:** each move between two stills, broken into named beats, each with a
   start and a length.
4. **Build:** the motion itself, on a scratch page where each part plays on a
   tap and shows its timeline.

Changing a story after the motion is built costs every later stage, so settle
each stage first. When the person asks for a change at a later stage that
changes an earlier one, such as a new moment in the story, go back to that
stage, update it and show it again.

The person decides matters of taste: what the story shows, whether a move feels
right, how close the camera comes. Settle questions of craft yourself, from this
skill's rules and common animation practice, such as which curve a camera move
takes or whether one motion overlaps the next. Bring the person only choices of
taste, and never a question this skill or animation practice already answers.

## 1. Story

Write the story the way you would tell it to a friend: three to five bullets,
each one thing that happens to the viewer, in the second person ("You open the
booklet and lean in to read"). The story names what the viewer wants, what they
expect, and what the product does that they did not expect.

- One scene tells one story. Show a second surprise in a second scene.
- The story starts in the middle of ordinary use: music already plays, a list
  already has rows. Nothing waits to be switched on.
- The story uses only what the product does today, or what the person has
  decided it will do. Never show a feature the product lacks, such as a level
  meter the app never draws, even when it would make the scene clearer: find
  motion the product has that tells the same thing, such as a progress bar that
  fills and a time that counts up.

Put the story on the scratch page above the scene, as the bullets, and agree it
with the person.

## 2. Storyboard

The storyboard is one still frame for each moment of the story: the state before
each action, and the state after the last one. Each frame has a caption of one
or two sentences: what changed since the last frame, and where the viewer looks.

Draw each frame from the scene's real markup in that state (Build, `start`), not
from a separate drawing, so the storyboard and the scene never differ. Show the
frames in order in a grid on the scratch page, with no motion.

Check the storyboard before you show it:

- Each frame differs from the one before it by one thing the story needs. When
  two things change, split the frame; when nothing the story needs changes, cut
  it.
- Everything else on screen stays still between two frames. A list that scrolls,
  a strip that recentres or a panel that shifts when nothing in the story asked
  for it pulls the eye away. Place each piece once, where it stays for the whole
  scene.
- The screens look and behave as the app does: a panel opens the way the app
  opens it, with the app's own components and the design system's art and
  made-up names.
- The camera frames what the viewer must read. Zoom in on small text until it
  can be read at the scene's size.

Agree the storyboard with the person before you build any motion.

## 3. Beats

A part is the move from one storyboard frame to the next. A beat is one thing
that happens inside a part: a rest, a tap, a camera move, a pan along a line.
Name each beat in three to five words ("Tap the first spread", "Rest on the
essay"), and give it a start and a length.

Pacing:

- **Rest before each action**, so the viewer sees the frame before it changes:
  0.35 to 0.5 s. Rest longer, up to 1.5 s, only when the viewer has something to
  read or notice first.
- **A tap** shows a ring at its spot for about 0.18 s, and its result starts
  when the ring fades.
- **A camera move** takes 0.9 to 1.6 s, eased at both ends. Move the camera only
  when the story needs a closer look or a wider one.
- **Reading** follows the eye: zoom in on the line, then pan along it at reading
  pace, about 2.8 s for a line of ten words, rest at its end, and move to the
  start of the next line.
- **Vary each rest** by up to 7% on each play, so the scene does not look
  machine-timed. Camera moves and transitions keep their length.

Every change is gentle: it eases in and out and never cuts. A focus effect, such
as blurring the lines around the one being read, fades in over about a second
and has soft edges, with the blur growing with the distance from the line. A
hard edge or a sudden change looks like a censor bar or a glitch.

## 4. Build

### The scene's shape

The scene is a module that takes the scene's root element and returns:

- `reset()`: puts the scene on its first frame.
- `still()`: puts the scene on its last frame, for viewers who ask for reduced
  motion.
- `listen()` (optional): starts what is already running when the scene starts,
  such as the playing track's clock.
- `parts`: one entry for each storyboard move, in order, each with:
  - `name`: the part's name, as the storyboard's caption heading gives it.
  - `start()`: draws the part's first frame at once, which is the storyboard
    frame before the move.
  - `run(step, tween, rest)`: plays the move. Every rest before an action goes
    through `rest(ms)`, every other wait through `step(ms)` and every timed
    change through `tween(ms, frame)`, so a player can stop the run and a
    timeline can measure it without real time passing. The player decides each
    rest's length: within 7% of `ms` when the scene plays, and `ms` itself on a
    timeline.

Before each beat, `run` names it: it sends a `scene-beat` event on the root
element, whose detail is `{ row, what }`: the beat's place among its part's
beats, counted from 0 each time the part runs, and its name. The scratch page's
timelines read these events, and the home page ignores them.

The scene draws its first frame when it is set up, with transitions off, so a
first play starts from the same frame as a replay. The first frame includes
every position the script computes, such as where a strip starts.

The bae website's two album scenes follow this shape:
`website/src/lib/details-scene.ts` (the parts and beats),
`website/src/components/DetailsScene.astro` (the markup and its states) and
`website/src/lib/scene-player.ts` (`step`, `tween`, `rest` and the home page's
player).

### The scratch page

Build and judge the scene on a scratch page that no commit contains. The page
shows, for each scene:

- the story, as its bullets;
- the whole scene, waiting on its first frame;
- one card for each part, waiting on the part's first frame.

Each card plays once when the person taps it, rests on its last frame for 0.7 s
and goes back to its first frame. A tap while it plays starts it again. Nothing
plays or loops on its own. Under each card, a timeline lists the part's beats:
the start, the length, the name and a bar for where the beat falls. The whole
scene's timeline lists its parts the same way.

While a card plays, a line moves across its timeline's bars at the scene's pace,
and the row that plays lights up. A click on a row plays the card from that row:
the rows before it pass at once, and the row plays at its own pace. A button at
the page's top right hides every timeline and shows it again; a hidden timeline
keeps its space, so nothing on the page moves.

`scripts/scene-cards.ts` builds these cards and timelines from a scene module of
the shape above. Copy it next to the scratch page and call `sceneCards` once for
each scene. The script adds the cards' and timelines' styles to the page, and
takes their colors from the page's text and accent color variables.

Each card plays its own copy of the scene, so the person can work on one part at
a time without playing the parts before it.

### Checking it

Picture the scratch page after each change and look at the picture before you
reply (in builds' projects, `builds web picture <url> --full-page`). A picture
shows each card's first frame and the timelines, never the motion, so read the
timelines for the pacing and ask the person to tap a card when only the motion
can show what changed.

When the person asks for a change, make it, picture the page and tell them what
changed in a line or two. Name the beat or part you changed, as its timeline
names it.
