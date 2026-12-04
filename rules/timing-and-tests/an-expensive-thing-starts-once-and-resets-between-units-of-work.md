---
paths:
  - '**/*.rs'
  - '**/*.swift'
  - '**/*.kt'
  - '**/*.cs'
  - '**/*.ts'
  - '**/*.tsx'
  - '**/*.js'
  - '**/*.sh'
  - '**/.app-build'
blocking: true
---

## An expensive thing starts once and resets between units of work

An app launch, a simulator boot, a build, a daemon, a server or a connection
costs far more than the unit of work that uses it: a screen, a test, a scene or
a step. Start each one once for the run, and reset what the units change between
them. Never start it again for each unit.

A review finds each of these:

- A loop over screens, scenes, tests or steps that launches an app, boots a
  device, starts a process, opens a connection or runs a build in each pass.
- A launch whose only job is to list the units, followed by one launch for each
  unit.
- A comment that says each unit gets a fresh process "so no unit starts from
  what another left".

What starts once is the app, device, process or connection. What resets between
units is the state the units change: the window, the view state, the stores and
the caches. A reset the app can do to itself (open a new window, clear a store,
navigate to the root) takes milliseconds. A launch takes seconds of CPU, and a
run that launches for each unit in parallel loads the machine far beyond the
work it does.

```swift
// Bad: one launch lists the scenes, then one launch for each scene. A run of
// 200 scenes launches the app 201 times.
let listed = try answer(of: host, for: "the list of scenes")
for id in ids {
    host.launchEnvironment[ShotLaunch.scene] = id
    let mark = try answer(of: host, for: "scene \(id)")   // host.launch()
    ...
}

// Good: launch once, and tell the running app which scene to show next.
host.launch()
let ids = try scenes(of: host)
for id in ids {
    try host.show(scene: id)        // the app resets its window and stores
    ...
}
```

When units cannot share one process, because one leaks state that no reset
clears, fix the leak (`fix-a-bug-at-its-cause`), or start one process for each
group of units and say in a comment which state forces the split.
