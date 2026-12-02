---
paths:
  - '**/tests/**/*.rs'
  - '**/*_tests.rs'
  - '**/*_test.rs'
  - '**/*Tests/**/*.swift'
  - '**/*Tests.swift'
  - '**/src/test/**/*.kt'
  - '**/src/androidTest/**/*.kt'
  - '**/*.Tests/**/*.cs'
  - '**/*.test.ts'
  - '**/*.test.tsx'
  - '**/*.spec.ts'
  - '**/*.spec.tsx'
  - '**/.config/nextest.toml'
  - '**/.app-build'
blocking: true
---

## Every test runs as fast as what it checks allows

A test does only the work that shows the behavior it checks. A test that does
more makes every run of its suite slower, and its time says nothing about the
code it checks. A review finds each of these:

- Setup that a test builds for itself when the other tests of its file or suite
  need the same, such as a library, a database or a server that each test builds
  again.
  - The suite builds it once and shares it, such as a fixture file that the repo
    contains, or a database that the suite builds once and each test copies.
- A whole file or a whole library as a fixture, when a few rows show the
  behavior.
  - A test of how a scrub fetches an audio file's head reads a file of a few
    frames, not a full-length song.
- A loop over cases in one test.
  - Each case is its own test, which the runner runs in parallel, times on its
    own and names when it fails.
  - A parameterized test whose cases the runner runs as separate tests, such as
    rstest's `#[case]` or Swift Testing's `arguments:`, counts as separate
    tests.

## A longer time limit says why

A time limit longer than its suite's default carries a comment next to it that
says what the test spends that time on and why it cannot spend less. Each of
these sets such a limit:

- a nextest override in `.config/nextest.toml` that gives a test its own
  `slow-timeout`;
- a `.app-build` `test-time` line that gives the tests whose name contains a
  part more time than the line's default;
- an XCTest `executionTimeAllowance` or a Gradle test `timeout` set for one test
  or class.

A review finds such a limit when its comment is missing, gives only measured
times ("170 s on Windows"), or names load, CI or a slow machine as the reason.
Those comments describe the machine, not the test's work: the fix makes the test
do less work, or states the work that the behavior needs.

A fixed wait, such as a sleep or a timeout used as a wait, is a finding of
`no-timers-in-place-of-knowing.md`, not of this rule.
