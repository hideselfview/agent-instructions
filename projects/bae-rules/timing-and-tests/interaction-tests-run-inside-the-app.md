---
paths:
  - bae-macos/**
  - bae-ios/**
  - bae-android/**
  - bae-avalonia/**
blocking: true
---

## Interaction tests run inside the app

A test of how a screen answers input runs inside the app's own process, on the
real core and a fixture library, and sends input to the views directly. Only a
few launch smoke tests on each platform go through the OS's UI test runner
(XCUITest, UI Automator).

### One test per interaction

Each thing the person can do on a screen, as the spec states it, is an
interaction, and each interaction has one test of one shape on every platform:
it performs the interaction as the person does (a click, a tap, a key, a menu
command), waits until the app signals it has settled, and checks two things: the
screen shows what the spec says the interaction does, and every view stayed
within its work budget, counted, never timed. A bug in an interaction gets its
failing test as that interaction's test, never as a test of another shape.

### Why

bae aims for a large suite of interaction tests, and a suite that large needs a
fast harness. XCUITest runs the test in another process, waits for the app to go
idle after each step and finds views through accessibility queries, so each step
costs seconds: the iOS playlist edit test takes 60 s on CI for work the app does
in under one. A test inside the app sends an event and reads the view at once.

### How, by platform

Every platform bae has or adds follows this rule, whatever toolkit it uses: its
first interaction test sets up an in-app harness, and no test goes through the
OS's UI automation instead.

- macOS: a bundle hosted in a started bae (baeAppTests and its sibling bundles).
  The test opens a window, sends clicks and keys with `window.sendEvent`
  (`HostedInput`), and picks menu items through the menu's own API.
- iOS: a bundle hosted in the app. UIKit has no public way to make a touch, so
  the test taps a control through its action or `accessibilityActivate()`, and
  drives a gesture through the code the gesture calls.
- Android: Robolectric tests in `app/src/test`, on the build host's JVM, with a
  Compose rule or a View's own methods. No test needs an emulator.
- Windows and Linux: the app's tests run its views in the test process, on the
  real core, and send input to them directly, as the toolkit's own test host
  allows (Avalonia's headless platform for today's app).

### Signs of a violation

- A new XCUITest or instrumented test that is not a launch smoke test.
- A test of an interaction in another shape, such as one that checks only state
  the screen doesn't show, or one that times the work.
- A test that waits a fixed time for the app to settle instead of reading the
  view after the event it sent.
