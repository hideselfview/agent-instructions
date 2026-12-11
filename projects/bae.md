# bae

bae is a personal music library and player. A Rust core reads and writes the
library and does all the work. Native apps on each platform show the library
through a generated bridge. coven syncs the library between devices through S3,
Dropbox, OneDrive or iCloud.

## Hard limits

- Never edit, build, commit or cherry-pick in `~/dev/bae` or `~/dev/coven`, the
  person's checkouts (Building and testing, Checkouts).
- Build and test only through `builds bazel` (Building and testing, Builds and
  tests).
- Never write to the person's keychain from a test, bench or probe, and never
  read it unless the person asks (Making a change, Checking a change).
- Never write a list id or a mention of the lists in a commit, a repo file or
  code (How work is tracked, Decision stack and work queue).
- Never put a real artist, album or song name in a file that lasts
  (projects/bae-rules/screen-content/no-real-artist-album-song-names-in-artifacts.md).

## Crates and apps

bae's Rust code is a workspace of crates, and each crate is one of five kinds:
domain, interface, composition root, shared crate or build tool. The crate table
of spec/bae.md §11.1 names each crate's kind. bae-bridge contains code of two
kinds: the apps' exports (an interface) and the composition root's entry.
bae-cast is an interface over bae-playback: its device protocols implement the
channel and sink that playback defines, and its session server serves fetching
receivers. `projects/bae-rules/modules-and-calls/interfaces-compose-domains.md`
states what each kind may use, and reviews check code against it.

- **Domain.** A domain is the only code that writes a set of the library's data,
  and its rules keep that data right
  (`rules/modules-and-calls/organize-code-by-domain.md`).
  - Its tables, triggers, writes and tests are in its homes ("Each domain owns
    its tables" below). A crate may contain several domains, as bae-import and
    bae-records do.
  - Other code reads its tables only through its fragments and changes them only
    through its writes and operations. Its fragments state every public fact of
    each thing it reads, derived facts included, and name no caller.
  - A domain may run the work that keeps its data, such as import's scans or the
    transfer queues' workers.
  - A domain uses the domains below it, through their fragments, writes and
    operations, and shared crates. It never uses an interface.
- **Interface.** An interface serves one kind of caller: the apps through the
  generated bridge, agents through MCP, Subsonic clients through Subsonic's REST
  API, and fetching receivers through the cast session's server.
  - An interface writes no table. It answers its caller with reads of its own
    and with the domains' writes and operations.
  - Its reads spread fragments of its own, written over domains' fragments and
    never over tables, and each of its fragments selects only the columns its
    callers use. A domain read that only one interface calls is that interface's
    read.
  - Its code never calls another interface's code. Two interfaces that need the
    same work call the domain that does it.
- **Composition root.** The composition root makes, opens and closes a library:
  it opens the library's store, builds each domain's owner, starts each
  long-lived service once, hands the apps' interface the open library and each
  other interface the parts of it that the interface uses, starts the
  interfaces, and closes everything in order.
  - Its entry is in bae-bridge, because the apps reach Rust only through the
    bridge: `BridgeHost` opens and closes a library, and `AppHandle::start`
    starts the desktop servers over it. Its other code is the bootstrap in
    bae-app-base, which opens the store, builds each domain's owner and starts
    the cast controller, and bae-desktop, which builds and runs the MCP and
    Subsonic servers. The `[composition_roots]` rows of
    `owner-construction-check.toml` name its files.
  - Only the composition root starts an interface. Starting an interface is the
    one use of an interface's crate that another crate makes.
  - The composition root starts each server, applies changes to its settings and
    reports its status. The apps' Settings screen shows the MCP and Subsonic
    servers' status through bae-desktop, and the apps' interface reads nothing
    of the library through another interface's answers.
- **Shared crate.** A shared crate writes none of the library's data and serves
  no caller: the store over coven, values, codecs, protocols and utilities that
  domains and interfaces use. It never uses an interface.
- **Build tool.** A build tool runs while bae builds, and no running app calls
  it.

The apps reach the core through bae-bridge:

- bae-bridge gives the apps the core through uniffi.
  - Its `Bridge*` records and enums are defined in Rust in
    `bae-bridge/src/types/`.
  - The build generates their Swift and Kotlin versions, which are gitignored.
  - To check a bridge type's fields, or whether an app type duplicates one, read
    `bae-bridge/src/types.rs` and its modules.

Each of bae's apps builds its screens to match their boards
(`projects/bae-rules/screen-content/build-each-screen-to-match-its-board.md`),
and no agent or coordinator asks the person about a difference between an app
and its board:

- A board settles what its screen shows: its words, layout and look. When the
  app differs, an implementing agent changes the app to match the board. Only
  the design session judges that the app is right and redraws the board
  (`projects/bae-rules/screen-content/the-design-session-settles-board-and-app-differences.md`).
- When neither the board nor the spec settles a behavior, such as whether a
  button is enabled in an edge case, the agent or coordinator that finds the
  difference picks the behavior that makes sense, and puts no such choice on the
  stack. The change that the agent makes, or that the coordinator queues, brings
  the app and the board into agreement and edits the spec in the same commit,
  and the agent's report or the queued item names the choice.
- A board edit that such a choice needs stays within the design system's
  existing components, and the implementing agent makes it in its branch, as for
  a change the person decided (`builds help workflow`, ROLES). A board edit that
  needs a new component or a change to the design system goes to the design
  session, which settles it in the same way.

bae has four apps:

- bae-macos is the macOS app, with the shared Swift package BaeKit. It is in
  development.

- bae-android is the Android app. It is in development.

- bae-ios is the iOS app. It is in development, with screens.

  - Each iOS screen matches its iOS board, not the Android app's screen
    (spec/bae.md §1.1). A choice that the iOS boards don't settle, such as a
    behavior, the words a screen shows, an edge case or an error, follows the
    Android app.
  - When the Android app doesn't settle a choice either, the coding rules and
    the instructions (~/.claude/CLAUDE.md and this file) settle it.
  - The spec and the iOS app agree, and an agent uses common sense, not the
    spec's text alone, to fix whichever one is wrong. When the spec differs from
    what the iOS app does, the agent updates the spec. When the app is clearly
    wrong and the spec states what the app should do, the agent updates the app.
  - No iOS work waits on the person's answer to a question. An agent that finds
    no answer in the boards, the Android app, the rules or the instructions
    settles the choice as the coordinator would, instead of sending it back, and
    names the choice in its report. For a choice other than a difference between
    the app and its board (above), the agent may also put the question on the
    stack (`builds question ask`), but it still makes its best choice, builds
    it, and says on the entry what it chose. An answer that differs later
    becomes new work. Such questions are rare, because the boards and the
    Android app answer nearly all of them.
  - Work that needs a step only the person can take, such as typing their sudo
    password at a Mac, still waits on that step, as a your-step question.

- bae-avalonia is the Windows and Linux app. It is paused until macOS and
  Android are done: it is a launch shell with no screens.

  - Don't add Windows or Linux screens.
  - When a bridge shape changes, bae-avalonia only has to compile against the
    regenerated bindings and pass its smoke test (`bae-avalonia/smoke-test.sh`
    on macOS).
  - CI's Windows and Linux jobs still run. When one fails, fix it then.

## Writing and reading the database

bae's library is one SQLite database on each device, which bae runs through
coven, a separate repo (`~/dev/coven`). coven syncs the database's rows between
devices through the person's cloud storage, merges writes that devices made
while offline, and gives bae live queries: SQL queries that coven reruns
whenever a write changes what they read.

### bae writes as if it were the only device

bae writes as though every device wrote to this one database, one write at a
time, in plain local SQL. Nothing in bae's schema, triggers or code is about
other devices, writes that arrive later, devices that were offline, or the order
in which remote rows apply. coven handles concurrent writes, rows whose parent
another device deleted, and conflicts. If a bae write cannot be written as
local, coven lacks something: fix coven, and never work around it in bae.

### Each domain owns its tables

"Crates and apps" above defines a domain. Each table is in the crate of the
domain that owns it: records are in bae-records and the import's tables in
bae-import, for example. bae-store has none. Only a domain's own code reads or
writes its tables, and tests follow the same rule. Other code reads a domain's
rows through the domain's fragments. The `[[database.domains]]` rows of
`owner-construction-check.toml` give each domain its files, called its homes,
and its tables. Two checks use those rows:

- For writes, the pre-commit hook runs coven's structural checker
  (`scripts/owner-construction-check.sh`), whose `database-boundary` rule
  refuses a write of a table from a file outside the homes of the table's
  domain.
- For reads, the fragments build step (`bae-fragments-build`) fails the build
  when a `fragment!`, `read!` or `write!` call reads a table of a domain whose
  homes don't hold the call's file. The build step checks no other SQL, and the
  rule covers that SQL too.

"Changing a table" below says where the SQL goes.

### Shapes change in one commit, with no compatibility code

This holds in bae and coven, for the sync, encryption and cloud storage formats
as much as for tables and bridge types
(`rules/necessary-code/change-a-shape-in-one-commit-with-no-compatibility-code.md`).

Never mention a reset to the person, even when a change that needs one lands.

### A screen shows its queries' rows

A screen runs one live query for each concern it shows, such as a list's rows,
the list's count or a header's totals. Rust turns each query's rows into bridge
types, and the app draws them, with no cache, enrichment or other step between
the query and the screen. Only a value from core that changes many times a
second travels another way, on a keyed latest-value stream, and state that
exists only on screen, such as hover or a drag in progress, stays in the view
that controls it. The full rules are
`projects/bae-rules/screen-reads/reactive-screens-read-plain-live-queries.md`,
`projects/bae-rules/ui-views/native-views-draw-fast-changing-values.md` and
`rules/ui-views/fast-updates-move-compositor-layers.md`, which says what a fast
value's view may change on each frame. Every plan, brief and review checks a
change's reads and fast values against these rules. A plan that proposes a shape
they forbid is wrong: raise it instead of building it.

## Building and testing

The `builds` tool manages checkouts, build folders and app builds
(`builds help`, `builds help workflow`).

### Checkouts

`~/dev/bae` and `~/dev/coven` are the person's main checkouts, where no agent
works (`builds help workflow WORKTREES`).

### Builds and tests

Every build and test runs through Bazel, and NativeLink runs each of its actions
on whichever Mac has room (`builds help`, BAZEL). Run each as a background task:

```sh
builds bazel build //bae-macos/bae:bae
builds bazel test //bae-store:unit_tests --test_arg=<test name>
builds bazel test //bae-macos/bae:baeAppTests --test_filter=<Class>
builds bazel test --affected
```

- A crate's targets are in its BUILD.bazel, which tools/bazel-gen writes from
  its Cargo.toml: `:unit_tests` for its own tests and `:test_<file>` for a file
  of its tests/ folder. Each app's targets are in its folder's BUILD.bazel.
- `--affected` builds and tests every target that depends on what the branch
  changed. Name single targets and tests instead while you work.
- Tests that open windows run only on a Mac whose screen is free, and iOS tests
  only where the simulator is free; NativeLink queues them until then.
- `scripts/cargo.sh` runs only cargo's commands that build nothing, such as
  `update`.

The Mac shots take each window in an area of 1600 by 1200 points at two pixels
per point, and the renderer fails a scene whose window is larger
(agent-instructions' `scripts/shots/harness/mac/ShotDisplay.swift`).

The window tests of the Mac app run as four targets, `baeAppTests_1` to
`baeAppTests_4`, so that both Macs share the work; `baeAppTests` itself runs the
whole bundle with one launch, for naming a class with `--test_filter`.
`baeAppTests` and the whole suites that only CI runs, `baeTests` and the Mac
`baeUITests`, are `manual`: `//...` and `--affected` leave them out, and they
run when a run names them.

Notarized macOS releases come only from `main`, and `scripts/release-macos.sh`
builds them on CI.

## Paths no review reads

No review reads bae.fm's website, so a branch that changes only the website
lands with no review (`builds help`, LANDING AND REVIEW). Reviews read the
design system in `design/system`, which the website reads, as they read other
design files.

- `bae:website/`

## Translation files

These files contain bae's text in every language. Only the text and copy rules
read them, and no code review does: `builds review copy` reads them, and
`builds review` gives them to no group (`builds help`, LANDING AND REVIEW).

- `bae:**/*.xcstrings`
- `bae:bae-bridge/loc/catalog.toml`
- `bae:bae-android/**/res/values*/strings.xml`

## Making a change

### Every commit keeps the spec current

`spec/bae.md` states what bae does. The spec is a draft, and the coding rules
outrank it. Every commit checks whether it changes or adds anything the spec
states or should state (behavior, a schema or sync shape, a user-visible rule),
and if it does, edits the spec in the same commit. A commit without its spec
edit is unfinished
(`rules/commits-and-repo-contents/every-change-agrees-with-its-product-spec.md`).

### Changing a table

A domain's SQL files are in the same folder as a `.rs` file of the same name,
with their trigger tests in `<stem>_tests.rs`. The schema is one migration,
which bae-app-base assembles (`SCHEMA`) from each crate's parts in crate order.
A schema change edits its domain's SQL file and never adds a second migration.
No library has to advance from an older schema: `scripts/reset-bae.py` resets
development data.

A test builds the library state it needs through the owning domain's own writes,
never by writing tables directly. When a test needs damaged data, such as a
value a CHECK refuses or a write that fails, a named function in the owning
domain writes it, and a test that must open a library file directly does so only
through `plant_in_library_file` in `bae_store::test_fixtures::planted_damage`.
bae-store gives no `Connection` to other crates, so a domain's tests open their
own in-memory library with `Schema::open_bare_library(&conn)`.

### Moving the coven pin

bae's `Cargo.toml` pins coven to one commit (`rev`). Move the pin as soon as
coven lands what bae needs. While coven lands a planned series of commits, move
the pin once, after the series.

To move the pin, change `rev` in `Cargo.toml` and the `commit` of coven's
`git_override` in `MODULE.bazel`, from which the typed lints come, to the same
revision (`//scripts:coven_pin` fails when they differ). Run
`scripts/cargo.sh update -p coven`, which rewrites the `Cargo.lock` entries of
every coven crate. Then bring Bazel's files up to date with them, and commit
them all together:

1. `builds bazel run //tools/bazel-gen:gen` rewrites the crates' BUILD files,
   the bridge crates' `Cargo.toml` and `Cargo.lock`, and
   `bazel/crates.MODULE.bazel`.
2. `CARGO_BAZEL_REPIN=true builds bazel build --nobuild //...` rewrites both
   crate locks, `cargo-bazel-lock.json` and
   `bazel/bridge-crates/cargo-bazel-lock.json`.
3. `builds bazel test //tools/bazel-gen:bazel_files` checks that every generated
   file is current.

### File size

A source file must not exceed 1,000 lines (`scripts/check-source-file-size.py`,
with its frozen per-file exceptions). A Rust file over 1,000 lines keeps its
`#[cfg(test)]` module in a sibling `_tests.rs` file. Split production code along
its domain and ownership boundaries. Don't expose an owner's state or duplicate
types to make a split compile.

### Checking a change

Check only what the change touches: the pre-commit hook and the tests of the
changed code (`builds help workflow WHAT AN IMPLEMENTING AGENT DOES`, step 5).
The hook formats the staged files and runs, through Bazel, the checks of the
targets they reach. Run the changed code's tests by name, such as
`builds bazel test //<crate>:unit_tests --test_arg=<name>`.

Tests, benches and probes never write to the person's keychain: use an in-memory
keychain (`Coven::in_memory`) or a temporary one. An entry in the synced iCloud
Keychain reaches every device on the person's Apple account. Read the person's
keychain only when they ask, for that task.

## How work is tracked

The person decides what bae does. A coordinator session, its agents, a judge
session and a design session do the work (`builds help workflow`, ROLES).

### Board matching

While bae's main checkout holds `plans/board-matching.md`, the coordinator runs
that plan round by round. The plan's work goes first and takes every host it can
use, and other queued work fills the hosts it leaves idle
(`builds help workflow`, DISPATCH).

### Decision stack and work queue

bae and coven share the lists of project bae in the `builds` store.
`builds help lists` says what each list holds, who writes what, and the order in
which the person answers the stack.

Work on the builds tool goes first in the queue (add it with
`--priority first`): every agent works through builds, so what it lacks slows
every agent.

### Items and briefs

An item with an implementation brief names its file, `plans/briefs/<area>.md` in
the main checkout (git ignores `plans/`).

## Logs and known build failures

- The macOS app logs to the unified log under subsystem `fm.bae.desktop`, and
  Debug builds keep every level.

- FFmpeg and libvips come from Bazel repositories pinned in
  `bazel/deps/dists.bzl`, the same on both Macs; nothing in the shell sets where
  they are.
