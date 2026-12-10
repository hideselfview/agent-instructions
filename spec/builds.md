# builds

**This document is a draft.** It records what the person has said about builds
so far, and parts of it are wrong. The coding rules in agent-instructions
outrank it: where it states a behavior that a rule forbids, the rule holds and
the text here is a mistake.

builds is the command-line program, in agent-instructions (scripts/builds),
through which the person's coding agents work on this Mac and its build hosts.
It hands out worktrees, runs every build, test and app build, keeps the work
lists of each project, reviews each branch against the coding rules, and lands
the branch on main. The spec states what builds does as an agent or the person
sees it: the behaviors and the rules builds enforces. It says nothing of how
builds does them; the code and its module comments say that. `builds help` says
how an agent uses each command, and nothing of how builds works inside.

The spec uses these words:

- **project**: a set of repos that share one set of lists, such as bae (the
  repos bae and coven) or builds (agent-instructions).
- **agent**: a Claude Code or Codex session that works through builds. The
  coordinator, the design session and the judge are agents with roles of their
  own.
- **main checkout**: the person's own checkout of a repo, such as ~/dev/bae.
- **side worktree**: a worktree an agent works in, named side-N.
- **land**: put a branch's reviewed commits on origin/main with `builds land`.

## The person's checkouts stay theirs

- No agent edits, builds, commits or cherry-picks in a main checkout. After each
  landing builds fast-forwards the main checkout to origin/main, and goes back
  to main from another branch when the checkout is clean.
- When the person's own commits or edits stand in the way, builds leaves the
  checkout as it is and puts a your-step question on the project's stack. No
  agent sends the person a git command, and nothing stashes or resets their
  edits.
- In agent-instructions the main checkout is the live copy of the rules and of
  builds itself: a landing there installs what landed.

## Agents read the workflow first

- Every agent runs `builds ack` at session start and after each compaction, and
  reads every part it prints. Until it acknowledges, builds refuses its
  commands, except help, the rules, install, the dashboard and the version.
- When the workflow text changes, the next builds command of each agent prints
  one line that sends it to `builds ack`, and `builds ack` shows one Before/Now
  line for each change the agent has not read. The commit hook refuses a change
  of that text that adds no such line.
- A coordinator, a design session and a judge also read the sections of their
  role.
- builds gives a Claude Code agent each coding rule that covers a file the first
  time the agent edits the file, with the findings that reviews confirm of that
  rule most often.
- The person's own terminal needs no acknowledgement.

## Searches start in the folder that holds the file

- A hook on the Bash tool refuses a recursive file search whose starting folder
  is the whole disk or a whole top folder, because such a search walks every
  file for minutes and loads the Mac's disk, which no token pool limits. The
  refusal tells the agent to search the folder that holds what it looks for.
- The searches are `find`, `bfs`, `fd`, `mdfind -onlyin`, `grep -r` and `-R`,
  `rg` and `ls -R`. The refused folders are `/`, the home folder (`~`, `$HOME`
  or `/Users/<name>`), `/Users`, `/Volumes`, a volume's root
  (`/Volumes/<name>`), `/System`, `/Library`, `/private`, `/opt` and `/usr`. Any
  deeper folder passes, such as `~/.gradle/caches`, `~/dev/bae` or
  `/Volumes/Builds/agents/X`.
- A search that names no starting folder starts in the folder the command runs
  in, and the hook refuses it when that folder is one of the refused folders.
  The hook follows `cd` and `pushd` through `&&`, `;`, pipes and subshells.
- The refusal names the folders to search instead: the repo or worktree, the
  build folder, `~/.gradle/caches` for a Gradle library, `~/.cargo/registry` for
  a crate, the Xcode derived data, and `builds help` for where builds keeps a
  file.

## Builds commands run as tasks, never detached

- A hook on the Bash tool refuses a command that starts `builds app-build`,
  `builds review`, `builds land`, `builds cargo` or scripts/cargo.sh detached
  from its shell, so that no build outlives the agent's watch of it. Without the
  refusal, an agent's `builds app-build ... > LOG 2>&1 &` leaves the build with
  no task that tracks it, and the build keeps its place and its processes on a
  stale commit when the agent commits again and starts a new build.
- The hook refuses a lone `&` that ends the command or the list or pipeline it
  belongs to (`a && builds app-build ... &`), `( ... &)` and `( ... ) &`,
  `nohup`, `setsid`, and `disown` in a command that runs one of these. `&&`, and
  the `&` of a redirection (`2>&1`, `&> LOG`), pass.
- The refusal tells the agent to run the builds command alone as a background
  task of its client and to read its output when the task ends.

## Worktrees and claims

- builds hands an agent a side worktree with a fresh branch from the repo's
  build base, and claims it for the agent so no other session takes it. Two
  agents never get the same worktree.
- A build that starts in an empty build folder starts from a clone of the same
  folder of a warm checkout of the repo that no build uses, for each kind of
  folder whose build reads a clone at a new path as up to date:
  - a cargo folder (`target` and the apps' `target-*` folders);
  - a Gradle project's `.gradle` and `build` folders. Gradle checks a task's
    files by content and by paths relative to the project, so every task of a
    cloned project is up to date.
  - builds clones no other folder. Xcode's derived data and SwiftPM's `.build`
    record their files by absolute path, so a build in a clone at a new path
    compiles every file again. builds knows no such rule for the other writers,
    such as dotnet, Lake or a script's output folder.
  - When a build uses every warm checkout, a `builds cargo` run says so, waits
    for the build in the best one to end, and clones that one into `target`, the
    folder it builds; it waits for no other folder. `builds new` and
    `builds setup` wait for no build: `builds new` holds the repo's picking
    lock, and an app build that holds its own worktree runs `builds setup` in a
    job worktree that may clone from it. They say so and leave the folder empty
    for the first build there. A `builds cargo` run starts cold only when the
    repo has no warm checkout, or when a cleanup deletes each one's folder while
    it waits.
  - This covers a new worktree, a host's job worktree that an app build claims,
    and a folder the cleanup emptied after the agent got the worktree:
    `builds new`, `builds setup` and each `builds cargo` run that takes its own
    place and stays on its Mac (not a mutants run, and not a run inside an app
    build's step) clone the empty folders, on macOS only, since only macOS has
    `clonefile`. `builds setup` clones only while no `builds cargo` run holds
    the checkout's build folder. A folder that holds any file is never cloned
    into.
  - All the cargo folders one clone fills come from the same checkout, and the
    worktree's unchanged files take that checkout's file times, so cargo reads
    the cloned builds as fresh. builds then records those times in the
    worktree's git index, so a later forced checkout, such as a job worktree's
    next claim or an app build's switch, rewrites only the files its commit
    changes. builds records them while a merge leaves files unresolved too, and
    leaves those files as they are. When any folder of the worktree but a Gradle
    project's already holds a build, such as a SwiftPM `.build`, the file times
    stay as they are: Xcode and SwiftPM read a changed time as a changed file.
  - Each Gradle project's folders come from one checkout: the one that holds the
    most of them, then the one whose folders changed last. Gradle reads files by
    content, so that checkout need not be the cargo folders' one.
  - The clone keeps every build script run except one whose `cargo:` lines name
    another checkout outside the run's own OUT_DIR, such as a link search into
    another checkout's FFmpeg; cargo runs that script again. Cargo replaces a
    run's own OUT_DIR with the clone's when it reads the run's lines, so the C
    libraries that aws-lc-sys and libsqlite3-sys build stay built.
- In a claimed side worktree, builds refuses an agent's app build, cargo,
  review, land, checks and item commands on any branch but the branch of the
  item that runs there.
- Work that origin/main lacks never disappears by accident: builds refuses to
  release, retire or hand out a worktree that has commits, files or scratch
  boards that no landing and no item keeps. The coordinator throws such work
  away only with `builds discard` or `builds item drop`, with a reason that
  builds records in the decision log.
- builds counts a scratch board (design/mocks/scratch.\*.dc.html) as work that
  origin/main lacks, because each design repo's .gitignore leaves scratch boards
  out of every commit. When an item stops, or its agent ends, with a scratch
  board in its worktree, the item keeps the worktree, and the stop's note names
  each scratch board. `builds discard` deletes a worktree's scratch boards with
  the rest of its work and names each in the decision it records.
- A local branch with unlanded commits that no worktree checks out and no item
  names shows on the dashboard as leftover work.
- `builds new` hands out the free side worktree that built most recently, and
  adds one when none is free. A free worktree keeps its build folders, and its
  job worktrees on the hosts keep theirs, so the next agent there starts warm. A
  job worktree stays on its host after the floor retires its worktree here, so a
  new worktree of the same name starts warm there, and only the host's floor
  deletes its build output. Besides `builds retire`, only the cleanup's floor
  removes free worktrees (Disk): under the floor, it retires them, the least
  recently built first. A worktree is not free while an agent that builds
  started still runs in it, even after the agent landed and builds released the
  worktree's claim, so two agents never work in one folder at once. The worktree
  becomes free when that agent's process ends.
- `builds item stop` and `builds item drop` end each agent that builds started
  and that works in a worktree the item runs in, before they release the
  worktree, unless another open item also runs or is kept there. A drop, which
  `builds item drop` makes and so does the answer, settle or done of a question
  that drops items, ends the agents only after the drop's record commits, so a
  refused drop ends no agent. `builds agent resume` with no `--item` starts the
  agent in the worktree of its item that runs, and an agent with no such item
  keeps its folder. Claude Code resumes a session from any folder. When the
  folder, or another worktree its items run in, no longer exists, because builds
  removed the worktree once its items landed, `builds agent resume` refuses and
  names the folder: the caller resumes the agent with an item that runs in a
  worktree, or starts a new agent. Resume also refuses to start an agent in a
  folder where another running agent works, and refuses a message for a running
  session whose item runs in another folder, naming the agent and both folders,
  because a running session cannot move: the caller stops the agent and resumes
  it.
- builds keeps one build base for each repo: a commit of origin/main, stored in
  builds' state beside the lists and never in the repo. Branches that start from
  or are rebased onto the same base share the stored steps whose keys cover the
  commit they build on, so app builds that start close together compile one
  bridge, not one each. The base moves only when a branch needs a newer one, and
  never backward.
  - `builds new` and `builds item take --repo` start a new branch from the base.
    When the item waits on an item that landed a commit of the repo that the
    base lacks, the take moves the base to the current origin/main first.
  - `builds app-build` of a branch that a worktree has checked out rebases the
    branch onto the base in that worktree, before it picks its commit, when the
    branch starts at or before the base and lacks commits of the base. It
    rebases only when the worktree has nothing uncommitted and no rebase, merge,
    cherry-pick or revert in progress, and no app build of the branch or of its
    tip running; otherwise it builds the branch as it is and prints one line
    that says why.
  - A branch that holds commits of origin/main past the base needs a newer base:
    builds rebases it onto origin/main, moves the base there, and prints that it
    moved the base.
  - When the rebase conflicts, builds aborts it, leaves the branch as it was and
    the base where it was, and refuses the build with a message that tells the
    agent to rebase onto origin/main and resolve the conflicts.
  - It prints the base and how many commits the rebase brought in, and builds
    the rebased commit. A rebase that keeps every line the branch changes keeps
    its review, and the message says so.
  - A ref that is not a branch, a branch no worktree has checked out, and main
    build as they are and move nothing. `builds land` rebases onto the newest
    origin/main.
  - Work that restarts on a branch that the base moved past rebases on the base
    before its first build or test run, under the same rules.
    `builds agent resume` fetches origin in each worktree of the agent, and for
    each branch that lacks commits of its target, its message tells the agent to
    rebase the branch first and says how many commits it lacks.
    `builds item take` of a worktree it did not make, one that the item kept or
    that `--worktree` names, prints the same line for that worktree. A fetch
    that fails fails the command.

## The lists

- Each project has a decision stack (what waits on the person), a work queue
  (what agents can do), a backlog (work that waits until the person starts it),
  and a decision log. builds keeps them outside every repo, and only builds
  commands change them.
- Every write records who made it, and refuses a write that names no writer.
- Every write lands whole or changes nothing. builds refuses a write that would
  leave the lists inconsistent: an item that waits on a closed record that never
  meets a wait, items that wait on each other in a circle, a question that
  blocks nothing and gives no reason, an item title that is not five to seven
  words, or a backlog item that runs.
- The stack asks the person one entry at a time, in one order: the entries the
  person placed first, then by how many open items each unblocks, then by effect
  (data loss, bug, slows agents, product design, cleanup), then oldest first,
  then the entries placed last.
- Only the person starts backlog work: a session starts an item only on the
  person's word. The dashboard's Backlog tab lists the backlog's items and
  starts none.
- A flaky test is queue work placed last, which an agent takes only once no
  other item is open. Speed work waits in the backlog, because it needs a quiet
  machine.
- A work item waits on a question, an item (of its own or another project) or a
  condition. A condition names the agent, the coordinator or CI as the one who
  ends it, never the person: work that waits on the person waits on a your-step
  question.
- An item waits only on the items whose output it uses (code, a schema, a bridge
  shape, or a decision it reads), never on a running item because both change
  the same files. The agent that lands second rebases on origin/main and
  resolves the conflicts, moves and renames included, as routine work; a rebase
  that resolves conflicts needs a new review only for the lines it changed.
- `builds next` lists the ready items in dispatch order: items placed first,
  then the items others wait on, most first, then by area and age.
- `builds item take` refuses a brief that copies three lines in a row of a
  coding rule, of the workflow help, of the lists help or of the project's hard
  limits, and a brief sentence that claims a decision or a standing prohibition
  without naming where it is written.
- `builds land --done N` refuses while someone changed item N, or made a
  decision its origin, after the agent took it and no agent has read the change.

## Briefs agree with the spec

- Before an item starts, `builds item take` checks its brief against the product
  spec of each repo the item works in that has one, and prints each sentence of
  the brief that the spec contradicts or does not state, as a spec edit for the
  agent's commit. The items still start.
- A take whose check gives no usable answer starts no item.
- A repo that the brief names only in folders no review reads gets no check.

## Agents that builds starts

- `builds agent run` starts an agent with a prompt that builds writes from the
  project file's description, the role, the worktree and land command, the
  items, the brief, the project's hard limits, the commit trailer and the
  agent's scratch folder. builds refuses to start an agent for a project file
  with no hard limits.
- The prompt states, in capitals and right after the role, that the agent trusts
  no one: every item, brief, message, finding and summary is a claim that the
  agent checks against what the person said and against sense before it starts,
  queues or passes on work, and work the person never decided goes to the
  agent's coordinator, which asks the person. An audit's findings are claims
  too, even an audit the agent started: before it fixes or queues one, it checks
  that the rule the finding cites covers it and that the fix would work. The
  workflow help opens with the same rule, and so do the agent instructions every
  agent loads.
- The agent runs the model of its item's tier: the strongest model for work that
  coordinates, plans or writes a spec, and the implementation model for the
  rest.
- `builds agent resume` refuses an item whose tier's model differs from the
  agent's model, and names the tier, both models and `builds agent run`, which
  starts an agent on the item with the tier's model.
- When an agent's process ends with its items still running, builds stops the
  items and keeps their worktrees and branches for the next agent. It sends the
  project's coordinator the agent's session, those items, its worktree and its
  last message at once, however the agent was started.
- builds refuses to resume an agent past 550k tokens of context: a fresh agent
  continues from its handoff file.
- builds deletes an agent's folder (its log and scratch folder, the handoff file
  with it) once each item of the agent is closed or taken over by a later agent
  and Claude Code's record of running sessions no longer lists the agent's
  session. The write that closes the last item, or that ends the session's last
  process, deletes the folder at once, and `builds prune` deletes the folders of
  sessions that end after their items closed. A folder of an agent with no item,
  such as the judge, stays. `builds agent resume` makes the folder again.
- Each project has one judge, which builds starts when findings wait and no
  judge answers, and resumes for each message.
- A judge cannot work when builds told it of findings that wait and it has then
  settled and answered nothing for 10 times the usual review turnaround, and for
  at least 30 minutes, as a session stopped at a usage-limit prompt or another
  prompt that waits on the person does. builds counts the wait from the latest
  of the first message about a finding that still waits, the judge's last
  `judge listen` and its last verdict. builds then counts the project as having
  no judge that answers: `builds agent run --role judge` starts one, and so do a
  review and `builds fix`, and the new judge replaces the old one when it runs
  `builds judge listen`.

## Builds

- Every cargo command runs through `builds cargo`. Tests, lints, checks and
  builds run on the host where they finish first, which may be another Mac or a
  Linux host, with the same output and exit status as on this Mac. Such a run
  waits for a core token on every host that can take it at once (a placement in
  each host's token pool, below), oldest job first across the hosts, and starts
  on the host where it would finish first: the moment that host's pool grants it
  a token. A cold build folder adds nothing, though a host's folder for the
  checkout may lack what changed since its last build there: the host's folders
  warm up by the runs it takes, and a time for them would keep work from a host
  whose tokens are free. While a host that has not granted a token could still
  finish the run sooner, were it to grant one then, the run waits for it,
  holding the best token it has; once none could, it starts on the best. On a
  tie it goes to the host whose pool had the most free tokens less those that
  hungry jobs waited for, then the warm host, then this Mac. A host whose memory
  pressure is not normal grants no token (below), and a host whose pool takes no
  placement takes no part; when no pool takes one, the run goes to the warm
  host, else this Mac. While builds is paused, a run waits in line for the first
  of those hosts that takes it, and places nothing. A run that has started stays
  where it is, though single crates' compiles of a run that stays on this Mac
  may go to another Mac (below). A command that needs this Mac stays here.
- A `cargo build` or `cargo rustc` run moves as a test does, but only to a host
  of this Mac's system and processor, since the caller then runs or links what
  it made. Once it passes, builds copies the files cargo made for the checkout's
  own packages, as cargo's `compiler-artifact` messages name them, from the host
  to the same paths in this Mac's checkout and build root, before the host's
  worktree goes back to the host. A run whose argument names another path for a
  product (`--out-dir`, `--artifact-dir`, or rustc's `-o`, `--out-dir` or
  `--emit <kind>=<path>`) stays here.
- A `builds cargo` run that could have gone to other Macs of this Mac's system
  and processor and stays on this Mac offers them its crates' compiles: cargo's
  `-j` is this Mac's cores plus theirs, and the compiler wrapper of each crate
  decides where the crate compiles. A compile takes its token here as every
  compile does while this Mac's pool has a token free, less those that hungry
  jobs wait for. Otherwise a compile of a library (no binary, test, procedural
  macro or other crate type that links, and no incremental compile) may go, when
  the median of its last 5 compiles recorded here (below) is at least 4 times
  its move: 150 ms of ssh round trips, plus its inputs' and outputs' bytes at
  750 MB/s, the rate measured over the cable between the Macs. Its wrapper then
  waits for a token in its job's pool here and in each such Mac's pool at once,
  oldest job first, and the compile runs where it would finish first: here at
  the moment this Mac's pool grants the token plus its time here, there at the
  moment that Mac's pool grants it plus the median of its last 5 compiles
  recorded there with their moves, or, before any, its time here plus its move.
  A compile that a crate's dependents wait for gains nothing on a slower Mac,
  and goes only when the wait here is longer. No list names the crates: their
  records do. The compiler wrapper reads the hit store (below) before it places
  a compile, so a compile that the store answers never goes. sccache can tell
  whether it has a compile only by running rustc for the crate's dep-info, so
  the wrapper cannot ask it first without that work, and a compile that only
  sccache would answer here may go.
  - A compile that goes reads on the other Mac the same files at the same paths
    under a mirror of this Mac's files there
    (`.compile-mirror/<this Mac's host name>` in that Mac's builds root): the
    crate's folder, the files that the dep-info of its last compile names, its
    build script's output folder, and its dependencies' metadata (`.rmeta`) and
    procedural macros, each in the dependency's own output folder; it reads a
    dependency's rlib only when cargo built that dependency with no metadata
    file, as for a crate whose types include a `cdylib`, since cargo starts a
    library's compile once its dependencies' metadata exists. A compile whose
    last compile left no dep-info stays here, since only that names the files it
    reads outside its folder. So does one whose dependencies' libraries are in
    its own output folder, as in cargo's older layout of one `deps` folder for
    every crate, since builds cannot tell which of them it reads, and so does
    one whose Rust sources name `CARGO_MANIFEST_DIR`, `CARGO_MANIFEST_PATH` or
    `OUT_DIR` other than to include a file, since rustc there would write the
    mirror's path into what it makes. builds sends only the files the mirror
    lacks or holds with another size or modification time, keeping each file's
    time, and the other Mac puts each in place by a rename and shares its blocks
    through its clone store.
  - There the compile joins that Mac's pool as its run's job, runs through that
    Mac's compiler wrapper with the variables cargo set for it, its paths
    written as the mirror's and its toolchain that Mac's, and rustc writes each
    mirror path as this Mac's (`--remap-path-prefix=<mirror>=`), so its outputs
    hold this Mac's paths as a compile here does. Its outputs, and its dep-info
    with this Mac's paths and its time kept, come back to the same paths here,
    each put in place by a rename, then what rustc printed, with this Mac's
    paths. The outputs stay in the mirror, so a later compile that reads them
    sends nothing. One line on stderr names the crate, the Mac, the time and the
    bytes sent and brought back.
  - A compile that the other Mac did not take, or that failed there, compiles
    here, and one line on stderr says why, naming rustc's first error there: a
    file that the crate's last dep-info did not name is missing there.
  - A mirror keeps each file until the Mac's build volume is under its floor;
    then the floor deletes the mirror's files with the rest of the build output,
    the least recently read first (Disk). The prune on each Mac deletes only the
    staging folders of runs that ended before they put their files in place.
- builds records each crate's compiles on each host. After every compile of a
  crate that passes, the compiler wrapper adds a line to the record of the
  crate's key: when it ended, the host it ran on, how long it took (on another
  Mac, from the send of its inputs to the end of its outputs' copy back), the
  bytes it wrote, and for a compile on another Mac the bytes sent. The key is
  the crate's name, its package's version, its crate types, what rustc emits,
  whether it compiles tests and its optimization level, and no path or commit,
  so a crate's compiles in every checkout and commit share one record. Each
  key's record is a file in `caches/compile-records` on the build volume that
  keeps the last 16 compiles, and the prune deletes one that no compile wrote
  for 30 days.
- A crate compiled through `builds cargo` writes the same bytes in every
  checkout: builds' compiler wrapper has rustc write the folder it compiles in
  as `.`, and a build script's output folder as `/OUT_DIR`. sccache strips that
  folder, the checkout that `builds cargo` builds, the cargo home and the home
  folder before it hashes a compile, so a crate one checkout compiled is a cache
  hit in every other checkout on the host, and in the shared compile cache on
  the other Mac, whose home folder has another name. A dependency compiles in
  its source folder in the cargo home, and its build script's output folder is
  in the checkout's target, so the checkout is what sccache strips from that
  folder's remap. A crate that compiles in its own folder's path or its build
  script's output folder's path as text (`env!("CARGO_MANIFEST_DIR")`,
  `env!("OUT_DIR")`) is the exception: it holds its checkout's path, so sccache
  hashes that path and the crate comes only from its own checkout's compiles.
  sccache cannot tell a crate that only includes a file from its output folder,
  as serde does, from one that keeps the path, so each such crate compiles once
  in each checkout that is no clone of a warm one.
- Two checkouts that compile one crate at once compile it once. Before the
  compiler wrapper runs sccache, it takes an exclusive file lock named for the
  compile's key (`caches/compile-locks` on the build volume): the SHA-256 of the
  command's words, with the compile folder and the top of the checkout that
  `builds cargo` builds each written as a mark, the bytes of each `--extern`
  file, and the bytes of each file of the crate's source folder outside folders
  named `target*`. cargo compiles a dependency in its source folder in the cargo
  home and writes its outputs in the checkout's target, so without the
  checkout's mark its words would name each checkout. `builds cargo` names the
  checkout to the wrapper in `BUILDS_CARGO_CHECKOUT`. The second checkout waits,
  then takes the first one's compile from the hit store (below). A compile that
  sccache does not cache (crate types bin, dylib, cdylib and proc-macro, and
  incremental compiles) takes no lock, and a lock that cannot be taken never
  fails the compile. The prune deletes lock files that no compile took for a
  day.
- A compile that a checkout on the host made before writes no new data: the
  compiler wrapper answers it from the hit store (`caches/compile-hits` on the
  build volume), with no sccache, rustc or core token. sccache keeps its entries
  compressed, so each of its cache hits writes every output in full. Once it
  holds the compile's lock, the wrapper looks up the compile's key: the SHA-256
  of the lock's key, the identity of rustc (the path, size, inode and
  modification time of rustc and of its toolchain's `librustc_driver`
  libraries), the remap of the build script's output folder, the `CARGO_*`
  variables but `CARGO_MAKEFLAGS`, the deployment targets, `SDKROOT`,
  `RUSTC_BOOTSTRAP` and `RUST_TARGET_PATH`, and the bytes of each static library
  the crate bundles, with the compile folder and the checkout as marks in each
  path. The key's records hold what the dep-info file names besides: each file
  rustc read whose bytes the lock's key does not hold, with its SHA-256, and
  each variable the crate reads with `env!`, with its value, which has the marks
  too, except for `CARGO_MANIFEST_DIR`, `CARGO_MANIFEST_PATH` and `OUT_DIR`.
  When each of a record's files and variables is the same in this compile, the
  wrapper clones the record's rmeta and rlib into the compile's `--out-dir`,
  with the current time, writes the dep-info file, and prints what the compile
  printed on stdout and stderr, each with this compile's folders in place of the
  marks. Otherwise it runs sccache, passes on what sccache prints and keeps it,
  and after a successful compile records it, with its rmeta and rlib as clones.
  A compile that runs on another Mac (below) is recorded the same way once its
  outputs and what rustc printed there come back, so the next checkout on this
  Mac that makes it takes it from the store and sends nothing. The store answers
  only rustc's compile of a `lib` or `rlib` crate that emits dep-info and no
  more than metadata and the rlib, into `--out-dir`, with no `-o`, `--print`,
  `-C save-temps`, incremental compile or source on stdin, whose folders' paths
  have no space or backslash. A record that cannot be placed or made prints one
  line why, and the compile runs as if the store had none. It does this only on
  macOS. The store has no cap: it keeps every record until the host's build
  volume is under its floor, which deletes the least recently used records with
  the rest of the build output (Disk). A record whose outputs a compile puts in
  place stays while that happens.
- Files that `builds cargo` has rustc write share disk blocks with every file of
  the same bytes that it wrote before on the host. builds' compiler wrapper runs
  sccache, and after a successful compile it hashes each output file of the
  compile that is at least 64 KiB. When the content store (`caches/clones` on
  the build volume) has a file with that hash, the wrapper replaces the output
  with a clone of the stored file that keeps the output's own modification time,
  so cargo still finds it fresh. Otherwise it clones the output into the store.
  It does this only on macOS and only when the output and the store are on one
  volume. A step that fails leaves the output as the compiler wrote it and
  prints one line why. The store has no size cap. A stored file that another
  file is a full clone of takes no disk of its own, since its blocks are the
  build folders' too, and deleting it would free nothing and keep the next
  output of its bytes from sharing them. A stored file that no other file is a
  clone of is the store's only cost, and it saves nothing, since the next output
  with its bytes would go into the store in its place and take the same room. So
  each cleanup deletes every stored file that APFS counts no clone of, last,
  once it has removed the build folders it deleted, whose files may have been
  the last clones. A compile that finds its stored file gone meanwhile stores
  its output in its place.
- Files that an app step writes in its worktree's build folders share disk
  blocks through the same store. Xcode writes each compile its cache answers as
  a new file, and Gradle unpacks each task its build cache answers, so each
  checkout's folders would otherwise take their full size. When a step that
  `builds programs hold` runs ends, builds hashes each file of at least 64 KiB
  in a folder of the checkout's `.build-dirs` whose status changed after the
  step started, and replaces it with a clone of the stored file of the same
  bytes, keeping its modification time, or clones it into the store. Xcode and
  Gradle then find the file unchanged. A file that a process holds open, such as
  a Gradle daemon's cache, stays as written. The step's status stays its
  command's, and when the sharing fails the step prints one line why.
- Xcode unpacks each Swift package's binary artifacts once per Mac and lock
  file, not once per build tree. Every step that `builds programs hold` runs
  gets `BUILDS_SWIFT_PACKAGES`, the folder `caches/swift-packages` of the build
  volume, and a repo's scripts resolve each Xcode project's packages into the
  folder there named for the hash of the project's `Package.resolved`, passing
  it as every xcodebuild's `-clonedSourcePackagesDirPath`. Every checkout of the
  Mac whose lock file has the same bytes shares that folder, and a lock file
  with other bytes gets a folder of its own. Two resolutions into one empty
  folder at once fail ("Couldn't check out revision"), so each script resolves
  while it holds an exclusive lock on `<folder>.lock`. An xcodebuild that finds
  the folder resolved changes nothing in it but its `workspace-state.json`. The
  folder is a shared cache: when the build volume is under the floor, the floor
  deletes its folders, the least recently written first, each only while it
  holds the folder's lock (Disk).
- Only `cargo test`, `clippy`, `check`, `doc`, `build` and `rustc`,
  `cargo nextest run` and `list`, and `cargo mutants` may go to a host: every
  other subcommand, such as `run`, `bench` or `install`, stays on this Mac. Such
  a run's arguments keep it on this Mac only when they name something a host
  lacks. A path inside the checkout, relative or absolute, goes, and the host
  reads the same file in its copy of the worktree. `--release` goes.
  `--target T` goes when the toolchain file of the run's folder lists T, since
  builds installs those targets on the host, and stays when the caller's
  environment sets a C tool, linker, runner or flags for T, which builds does
  not pass to a host. A path outside the checkout, `--message-format` and
  `BUILDS_CARGO_HOST=local` keep the run here. A measurement that compares its
  numbers with this Mac's sets `BUILDS_CARGO_HOST=local`.
- `builds cargo` prints cargo's JSON messages on stdout when the caller names a
  JSON message format (`--message-format=json…`, or
  `--cargo-message-format=json…` for nextest), as cargo itself does, and builds
  reads the same messages to record the build copies cargo used. builds refuses
  a message format that is no JSON (`human`, `short`), because cargo then
  reports none of the build copies it used.
- Build scripts, compilers and test programs get the variables that give them
  the host's cores and the job's tokens and mark their processes. builds passes
  cargo none of the variables that only tell builds how to run the command.
- A cargo run may take dependencies from other sources than the manifests name,
  with `--config 'patch.…'` settings, and its Cargo.lock then names those
  sources: coven's check of unused `pub` items over coven and an app updates the
  app's Cargo.lock to coven's crates in a local checkout for one run. When a
  program that builds starts before cargo, such as the build of a repo's tool,
  runs cargo in the same checkout, that cargo run takes the same patch settings,
  so it builds against the same Cargo.lock.
- When ssh to a host exits 255 under a job's command, builds fails the run and
  reports the last lines ssh printed on its stderr, with what each Mac's power
  log records of sleeps while the command ran. It does not run the command
  again. An ssh command line longer than 4096 bytes runs on a connection of its
  own, not through the host's shared connection, because the shared connection's
  socket cannot take a longer request together with the command's stdin, stdout
  and stderr.
- builds keeps the sessions it opens on a host's shared ssh connections under
  the host's limit (`MaxSessions` in its sshd, 10 when its configuration says
  nothing), so the host refuses none and no command falls back to a connection
  of its own. It counts the sessions of all its processes, and opens another
  shared connection to the host (up to 4) once a connection has the limit minus
  2 sessions open, which leaves 2 for git and rsync. A command that finds every
  connection full waits for a session to end. A shared connection that has no
  command on it for 10 minutes ends. builds reads the limit once from the host's
  `sshd -T` and records it, and takes 10 where that command is not allowed.
- builds installs the Rust toolchain a checkout pins before cargo runs on any
  host.
- No job books cores or memory: each host's token pool (below) hands its cores
  out. Every `builds cargo` and `builds lake` run, each step of an app build,
  each `builds run` job and each `builds simulator run` joins the pool of the
  host its commands run on, and its tools run with every core of that host:
  cargo's jobs and test threads (`RUST_TEST_THREADS` and `NEXTEST_TEST_THREADS`,
  unless the caller set them), and `BUILDS_CORES` for a step's commands, which
  pass it to xcodebuild's `-jobs`, Gradle's `--max-workers` and the test
  threads. On a Mac, a test program that `builds cargo test` runs then gets as
  many test threads as it holds tokens, up to that count (below). The job's
  pipe, which its commands get in `BUILDS_TOKENS`, and as make's jobserver in
  `MAKEFLAGS=--jobserver-auth=fifo:<pipe>` and
  `CARGO_MAKEFLAGS=-j --jobserver-auth=fifo:<pipe>` for every command but cargo,
  limits how many of their processes run at once. cargo gets no such jobserver:
  it makes one of its own, of `-j` the host's cores (plus those of the Macs that
  its compiles may go to, above), and starts every crate whose inputs are ready,
  and the compiler wrapper of each crate takes the crate's token from the pool
  as a request of the job (below), or compiles the crate on another Mac. The
  token it took is rustc's own, and the wrapper gives rustc a pipe of its own as
  its jobserver, a part of the job (below), from which rustc's extra code
  generation threads read tokens. sccache's server runs rustc with the wrapper's
  `MAKEFLAGS`, so a rustc that the server runs takes its threads' tokens from
  the wrapper's pipe too. In a step of an app build, the step's hold takes a
  token for each core that the step's processes keep busy beyond the tokens they
  hold (below). `.app-build` lists no `cores` line, and builds refuses one.
  - Some of a step's processes take no token of their own: the app under test
    and its test runner, the processes of the simulator device the step runs in,
    Xcode's build service and Swift driver, and the threads that a tool runs
    beyond the one token it holds. The `builds programs hold` that runs the step
    reads, once a second, the CPU time of every process of the step (the figures
    below), and asks the job's pool for the token time that the job's processes
    held, over the pool's socket (`held`, answered with the token-milliseconds
    they held since the job joined it and the pool's process, which tells one
    pool from the next). Over the last 5 seconds, the cores the step's processes
    used, less the tokens the job's other processes held, rounded to the nearest
    whole number and at most the host's cores, is the number of tokens the hold
    then holds. It asks the pool for each token it lacks as a request of the
    job, as a compile does, and gives back each one it holds beyond that number,
    the latest first. So a test or shots run holds a token for each core that
    the app under test, its test runner and the simulator use, an Xcode step
    holds one for each core of its build service and driver beyond its compiles'
    tokens, and the pool's count of tokens out follows the cores the steps use.
    The hold's tokens come after the cores were used, one look later, and they
    keep the next younger job's work from starting while the step's work runs
    outside its tokens.
  - The cleanup (below) walks folders on threads of its own process and deletes
    them with `rm`, and none of these takes a token. While it runs, it joins its
    host's pool as the job `builds cleanup`, which started when the cleanup did,
    and holds tokens as a step's hold does. Once a second it reads the CPU time
    of its own threads and of every process below it, less that of each process
    that joined the pool as a job of its own and the processes below that, which
    hold that job's tokens; when such a job ends, the work gains what the job
    used after the last look. Over the last 5 seconds it holds a token for each
    core that time kept busy. It starts its work at once and never waits for the
    pool or a token, and it gives its tokens back and leaves the pool when its
    work ends. A cleanup on a host where no pool answers holds no tokens and
    says so.
  - Each C and C++ compile that a build script starts takes a token from the
    pool as a request of the job, as a crate's compile does. builds gives cargo
    `CC_<target>` and `CXX_<target>` for this host's target and each target that
    `--target` names, which the cc crate, and the cmake crate through it, read
    before every other compiler variable. Each names a script that runs, through
    builds' C compiler wrapper, the compiler that the cc crate would otherwise
    use: the one the first of `CC_<target>`, `CC_<target with underscores>`,
    `HOST_CC` or `TARGET_CC`, and `CC` names, as the caller set them, and else
    `cc` and `c++` for this host's target and `clang` and `clang++` for Apple's
    iOS, tvOS, watchOS and visionOS targets. The cc crate searches for the
    compiler of any other target that the caller names no compiler for, and such
    a compile takes no token. The compiler runs with `BUILDS_TOKEN_HELD` set, so
    a wrapped tool it starts takes no second token. What a build script does in
    its own process, such as bindgen's parse of C headers, and the archiver it
    runs take no token: they run under cargo's own `-j` limit. A crate whose
    compile sccache answers from its cache takes a token for the moment the
    wrapper takes to run.
  - builds' C compiler wrapper runs each compile to an object file (`-c`)
    through sccache, unless the compiler's words name a wrapper already, so a C
    or C++ file that a build script compiled in one checkout is a cache hit in
    every other checkout on the host. It has the compiler write the folder it
    runs in as `.`, the cargo home as `/cargo` and the home folder as `/home`
    (`-ffile-prefix-map`, the widest first, so the narrowest that a path starts
    with wins), and has sccache strip those folders before it hashes the
    compile. So the object file names none of them, and a hit writes the bytes
    that the compile would write in this checkout; without the maps a hit would
    hold another checkout's paths, such as a generated file's `__FILE__`. It
    strips and maps no folder that lies in the checkout that `builds cargo`
    builds or that holds the build script's output folder: sccache strips the
    folders from the source's text too, so a hit would hold another checkout's
    path in a string, such as a generated header's, which no map rewrites.
    sccache keys a C compiler by its file's bytes and its `__VERSION__`, so a
    new Xcode's clang misses. A link, a version probe and any other call of the
    compiler run the compiler itself.
  - A cargo run that a step or a job started joins nothing and reserves nothing:
    it takes its tokens from that job's pipe. It fails, naming the job's
    reservation and `BUILDS_TOKENS`, when it descends from a reservation and a
    script between them dropped the variable. Each program that a cargo run
    starts before cargo, such as the build of a repo's tool that the host lacks,
    runs inside the run's job and gets its variables, so a cargo run that the
    program starts joins nothing more. A build of a repo's tool that
    `builds tool` or `builds setup` starts reserves its own place and joins the
    pool, and gives the job's variables to the build's program in the same way,
    so a cargo run that the program starts in any folder, such as fetched
    sources outside every checkout, joins nothing more. A run inherits only from
    the reservation of a job that started it, never from the hold a process
    takes for its own upkeep.
  - A job whose commands run on another host joins that host's pool there,
    through `builds token-pool join`, as the job it is, with its start.
  - The person's own build (`builds build-app`) of each app runs as the step of
    `.app-build` whose command is the build's: it reserves the things that step
    uses as the person's own job and joins the pool, and its command gets the
    host's cores in `BUILDS_CORES` and the job's pipe; builds refuses a build
    that no step names.
  - A cargo run reserves its place only once it can compile: it first takes a
    lock on its checkout's build folder, which it keeps until cargo reports it
    has compiled, so a run that waits for another run's compile in the same
    folder holds no core token while it waits.
- For each step of an app build of its own, builds records the CPU time its
  processes used in each interval of about 5 seconds of its run, which shows its
  peaks. Each time a waiting job looks at the hosts, builds takes for each host
  the first reason of these that keeps the job off it: builds is paused; a job
  there holds the windows the job needs; a stop of idle Gradle daemons holds
  them there; jobs hold every simulator device the job may use there; a job
  ahead of it in line waits there for a thing the job uses too; or a process
  outside builds' records holds a lock the job needs. The job's record in the
  ledger carries the reasons of its latest look.
- builds records, for each `builds cargo` run that reserves its own place, the
  CPU time of every process cargo starts, the compiles that sccache's server
  runs for it included, and how long cargo ran, measured on the host that ran it
  with the meter of an app build's steps, and the token time the run's job held
  meanwhile, which the host's token pool says (`builds_cargo_run_cores`). The
  CPU time over the wall time is the cores the run used, and the token time over
  the wall time the tokens it held, so the cores that a run uses beyond its
  tokens, such as the work a build script does in its own process, show beside
  them. A run on another host measures cargo there and passes the figures back
  to the run here. A run inside a step's or a job's reservation records none,
  since that job's own figures count its cargo, and neither does a run that a
  stop signal ended. A run whose pool does not say what its job held, or whose
  pool started again while cargo ran, so that no one pool counted all its
  tokens, records none either and says why on stderr, and cargo runs all the
  same.
- builds records why each build compiled. For each `builds cargo` run of
  `build`, `check`, `clippy`, `doc`, `rustc`, `rustdoc`, `test` or `bench` whose
  stderr passes through builds (a run whose stderr is a terminal prints its
  own), builds runs cargo with `-v`, unless the caller named `-v`, `--verbose`
  or `--quiet`, and reads the `Dirty <unit>: <reason>`, `Fresh <unit>` and
  `Compiling <unit>` lines. It keeps one row for each unit that cargo called
  dirty or compiled, in the order cargo printed them, with cargo's reason (a
  unit that cargo compiled after no `Dirty` line, which no earlier build left a
  fingerprint of, has no reason), and how many units cargo called fresh. A
  caller that named no `-v` sees what cargo prints without it: builds keeps the
  `Dirty` and `Fresh` lines and the `Running` lines of the compiler and of build
  scripts out of the output. A run on a host reads the lines there and passes
  the units to the run on this Mac, and a run in a step on a host passes them to
  the build that runs the step. For each step of an app build, builds also
  records the Swift files that xcodebuild compiled in each target, read from the
  `SwiftCompile` lines of the step's output, each file once however many
  architectures compiled it. The project's store answers "what made this build
  compile" with no rerun: `builds_cargo_run_unit` and `builds_cargo_run_fresh`
  hold the units of each run in `builds_cargo_runs`, and
  `app_build_step_swift_file` holds the files of each step in `app_build_steps`,
  both by `run_id` (and a step's `position`).
- `builds run [--host <name>] [--name NAME] -- <command>...` runs any command
  that is not a cargo run or an app build as a job in the ledger and the token
  pool, so that no heavy work runs outside them. Agents run through it each
  command they expect to use more than one core or more than 1 GB of memory for
  more than a minute (`builds help workflow`, WHAT AN IMPLEMENTING AGENT DOES,
  step 5).
  - The job reserves its place like every job, which it gets at once unless
    builds is paused, and joins the token pool of the host it runs on. Both end
    when the command ends or a stop signal reaches builds, which passes the
    signal to the command's process group. The command runs under `nice` as
    every job of an agent does, with the job's variables, and its output and
    exit status pass through.
  - With no `--host`, or `--host local`, the command runs under
    `builds token --`, so it holds one core token of the job's while it runs. A
    `builds run` inside a job (with `BUILDS_TOKENS` set) joins that job, and its
    command borrows the token of the `builds token` that runs the outer command
    (below), so it starts at once in a full pool.
  - With no `--host`, or `--host local`, the command runs on this Mac in the
    folder it was given. With `--host <name>` for another host, builds reserves
    the job's place there and runs the command as `builds remote run --working`
    runs it, joined to that host's pool, in that host's copy of the repo whose
    top folder is the current folder, on a commit of that folder's files. builds
    names the job by `--name`, else by the command's program name, and records
    nothing of what the command used. builds never places a `builds run` job on
    another host unless `--host` names it, since it cannot tell which files and
    programs the command needs there.
- `builds token [--count N | --test-threads] -- <command>...` runs a command
  while it holds N core tokens (1 without `--count`) of the job whose pipe is in
  `BUILDS_TOKENS`. It asks the job's pool for its N tokens over the pool's
  socket, as one request of the job, as a compile's wrapper does (below), and
  waits until the pool grants them, all at once. It then runs the command with
  the same standard streams and environment, and holds the request's connection
  open until the command ends. The kernel closes that connection when
  `builds token` ends, however it ends, SIGKILL included, so the pool counts its
  tokens as free again at once: no token that `builds token` took stays out
  after it ended, so the job's next tool never waits for one. While the command
  runs, `builds token` only waits for it, so it lends its tokens to the requests
  that the command's processes make: the command gets the request's name in
  `BUILDS_TOKEN_LENDER`, and each request of a process with that variable names
  it as its lender (below). A `builds token` that a command of another one
  starts, such as the one a `builds run` inside a job runs, thus runs on the
  outer one's token. It exits with the command's code, or 128 plus the signal
  that ended the command. A SIGINT, SIGTERM or SIGHUP that reaches it goes to
  the command first; one that arrives while it waits gives back the tokens it
  got, runs nothing and exits with 128 plus the signal. With `BUILDS_TOKENS`
  unset or empty it takes no token and runs the command in its own place, and
  with no pool socket beside the job's pipe it says so and runs the command with
  no token. It is the one way wrappers, scripts and helper programs take tokens,
  and it starts before anything else of builds does.
  - On a Mac, `builds cargo bench` and `run` and `builds cargo nextest run` and
    `list` pass cargo the `--config` argument
    `target.'cfg(all())'.runner=["<builds>", "token", "--"]`, so each test
    process, benchmark and program cargo runs from the code it built holds one
    token while it runs. nextest runs each test in a process of its own.
  - On a Mac, `builds cargo test` passes cargo the runner
    `["<builds>", "token", "--test-threads", "--"]`, so each test program holds
    one token for each thread it runs tests on. Rust's test harness runs a
    program's tests on as many threads as its `--test-threads` argument says,
    else `RUST_TEST_THREADS`, else the host's cores, and that count is the most
    tokens the program may hold. `builds token --test-threads` takes its first
    token as `builds token` does, then asks the job's pool once for each further
    token with a try: the pool grants a try at its next look when the job's turn
    has a token free, after the job's waiting requests, and else answers `busy`,
    so a try never waits for a token that another job gives back. The program
    then runs with `RUST_TEST_THREADS` set to the tokens it holds, and with that
    count in place of the value of its `--test-threads` argument. A try that
    fails, as when the pool stops, holds no token, and `builds token` says why
    on stderr. With no pool beside the job's pipe, or with a `RUST_TEST_THREADS`
    that the harness refuses, the program runs as it was given. cargo also runs
    each doctest's program and each target with `harness = false` through the
    runner: such a program runs threads of its own, and `builds token` tells it
    from the harness's by its symbol table, which names one of the functions of
    the harness's crate whose names start with `test_main` (such as
    `test::test_main_static` or `test::test_main_env_args`, by toolchain) only
    in a program the harness built. It runs a program whose table names no such
    function as it was given, on its one token, and one whose file it cannot
    read that far on one test thread, saying why on stderr. Build scripts and
    procedural macros run as part of a compile and do not go through the runner.
    cargo refuses a second runner for the target, so builds sets this runner on
    macOS only, leaving bae's Linux runner alone.
  - The comparison program that builds starts to compare a cached run's pictures
    again (`builds shots recheck`, which `builds shots check-program` and the
    cache lookups start) runs under `builds token --` and holds one token.
- Every xcodebuild that a builds job runs builds with the settings file that
  `XCODE_XCCONFIG_FILE` names, which selects the toolchain
  `fm.bae.builds.tokens` (`TOOLCHAINS`). builds makes that toolchain in
  `~/Library/Developer/Toolchains` from the selected Xcode's own: each of its
  tools is a link to the real tool, except `swiftc`, `swift-frontend`, `clang`
  and `ld`, which are scripts that run the real tool under `builds token --`.
  Each Swift compile, C compile and link then holds one token while it runs, and
  a compile that Xcode's compilation cache answers starts no tool and takes
  none. A wrapped tool that another wrapped tool starts, such as the `ld` that
  `clang` starts, takes no token of its own (`BUILDS_TOKEN_HELD`). Xcode's build
  service and the Swift driver run in no wrapped tool, and the step's hold takes
  the tokens of the cores they use (above). builds makes the toolchain again
  when the selected Xcode's path or version, the path of `builds`, or the text
  of the wrappers changes. Builds that start Xcode steps at the same time and
  all find the toolchain out of date make it once between them: one makes it
  while it holds a lock, and each of the others then finds it made. A run whose
  one argument asks the tool for its version (`-v`, `-version`, `--version` or
  `-version_details`), as Xcode's build service asks each tool before it builds,
  does no work and takes no token. Settings that name the wrappers
  (`SWIFT_EXEC`, `CC`, `LD`) are not used: Xcode then turns explicit modules
  off, and it ignores a toolchain named by a path.
- The same settings file turns on Xcode's compilation cache, with one store on
  the build volume (`caches/xcode-cas`), and maps the checkout's working tree
  and build folder to the same names in every checkout, so that one checkout's
  compiles are cache hits in the others. A checkout in `/private/tmp`,
  `/private/var` or `/private/etc` builds with the cache off: Xcode names its
  files both with and without `/private`, and Xcode 27.2's build service crashed
  there while it replayed a cache hit's warnings.
- `builds install` writes an init script to `~/.gradle/init.d` on this Mac and,
  through `builds host setup-here`, on each host, which every Gradle run reads.
  When `BUILDS_TOKENS` is set, each task takes its tokens (below) when its own
  work starts and returns them when Gradle reports the task finished, whether
  the task succeeded, failed or was skipped. The task's tokens are one request
  of a `builds token --count N` that the script starts, with this run's
  `BUILDS_TOKENS` and `BUILDS_TOKEN_LENDER`, and that holds them until its input
  closes: the task's finish closes it, and so does the end of the Gradle daemon,
  however it ends, so a daemon that is killed keeps no token. A task that has no
  action of its own, such as `assembleFullDebug` or `preBuild`, takes none, and
  neither does a task that is up to date or comes from the cache, since none of
  them runs an action. With `BUILDS_TOKENS` unset or empty no task takes a
  token. The script reads `BUILDS_TOKENS` and `BUILDS_TOKEN_LENDER` only while
  tasks run, so every run, in a job or not, has the same configuration: each
  job's pipe has a path of its own, and a configuration that read the path would
  miss Gradle's configuration cache in every job, and its tasks would get build
  cache keys that runs outside jobs never share. A task takes one token for each
  thread it runs at once, and the script counts them as the task starts. The
  script leaves `--max-workers` as it is.
  - A Kotlin compile takes 4 tokens, and the script starts the Kotlin compiler
    daemon with `-XX:ActiveProcessorCount=4` (added to the daemon's own
    `kotlin.daemon.jvmargs`, else `org.gradle.jvmargs`), so the compiler's
    threads stay within the tokens it holds.
  - The Android Gradle plugin has no setting for a task's thread count: it runs
    D8 on the thread that calls it, and a dex build or dex merge runs one Gradle
    worker for each bucket of its classes. A dex build takes one token for each
    bucket (the task's `numberOfBuckets`, which `android.dexingNumberOfBuckets`
    sets and which is half the processors unless it is set). The one JVM setting
    that caps the threads of Gradle's own daemon, where the Android tasks run
    (`-XX:ActiveProcessorCount` in `org.gradle.jvmargs`), can only be set for
    the whole daemon in a properties file, where it slows dex building to a
    third of its speed at 4.
  - A dex merge's buckets are mostly empty, and a merge in one bucket runs D8 on
    a pool of every processor that no setting caps. Resource merging compiles on
    the plugin's aapt2 pool, which the whole build shares. Each takes the most
    cores it used in any second of bae's app build, rounded up (Android Gradle
    plugin 8.7.3, on 14 processors): a dex merge used 3.4 and takes 4 tokens,
    and resource merging used 2.9 and takes 3.
  - Every other task takes one token.
  - No task takes more than half of Gradle's `--max-workers`, which builds sets
    to the host's tokens: a request waits until all of its tokens are free at
    once, and no younger request gets a token meanwhile, so a task that asked
    for every token would hold the whole host idle while it waits.
- Each build host runs one token pool, which hands the host's cores out to jobs
  as tokens, one token for each core unless `builds token-pool size <count>` set
  fewer on that host (`cores` goes back to one for each core), which starts the
  pool again with that count; jobs that hold more than the new count keep their
  tokens and get no more until they hold fewer. `builds install` starts it on
  this Mac and `builds host setup` on each other host, as a launchd job (a
  systemd unit on Linux) that starts the pool at login and again whenever it
  exits; an install starts the pool again only when the pool's code or protocol
  changed, and only once no job of the old pool holds or waits for a token
  there, so every running job ends on the pool it started with (below). A job
  joins the pool of the host its commands run on with a named pipe of its own in
  the pool's folder (`.token-pool/jobs` on the build volume), over the pool's
  socket, and stays joined while its builds process runs: when that process
  ends, however it ends, the pool counts every token it handed the job as free
  again. A job on another host joins there through `builds token-pool join`,
  which runs the job's command with the pipe and exits with its status.
  - A job that may start on several hosts places itself in each of their pools
    before it joins any: `builds token-pool place` on another host, over ssh. A
    placement stands in the pool's line at its job's start, as a job does. The
    pool answers it at once with its free tokens and the jobs that wait for one,
    and grants it one token in that answer when a token is free for it then,
    else when its turn comes. The job starts on one host and ends its placements
    on the others, which frees any token they were granted. A cargo run's
    placement there keeps its token until the run has joined that pool, whose
    join ends the placement (`builds token-pool join --placed`), so no younger
    job takes the core the run starts on while it sets up. An app build ends
    that placement too once it has its Mac (app builds, below). A placement
    whose pool starts again before it was granted asks the new pool again; a
    granted one holds nothing more.
  - The pool answers `jobs` over its socket with its tokens and each joined job
    and placement, the oldest first: the tokens its processes hold, whether it
    holds none and wants one (it waits), how long it waited (until now while it
    waits, else until its first token), and whether it is a placement.
    `builds token-pool jobs` prints that answer for this host's pool, which the
    dashboard runs on the other hosts over ssh. The dashboard's Jobs table shows
    a job's placements as one row that waits on every host it names (under a
    host group named for them, such as "local or m1"), and, once a pool granted
    it a token, as that host's row, which starts.
  - The pool cannot see a process that waits for a token, and a job's processes
    give tokens back into the job's own pipe. So 50 times a second, and as soon
    as a process gives a token back into a pipe the pool left empty, the pool
    takes every token out of every pipe and hands the free tokens out again, to
    the jobs in the order they started, the oldest first; a step of an app build
    stands where its build started.
    - A job whose processes took every token the pool last put in its pipe is
      hungry, and gets every free token, so no younger job gets a token while an
      older one is hungry.
    - A job that left a token in its pipe gets one spare token, and when it has
      kept spares for 100 ms, it waits twice as long for its next spare each
      time, up to 1.6 s.
    - The pool takes only tokens that no process has read, so a process keeps
      each token it reads until it gives it back. A process that is killed
      before it writes a token back loses it, and the pool counts the token as
      the job's until the job ends. So no tool of builds reads the job's pipe:
      the compiler wrappers, `builds token` and Gradle's tasks take their tokens
      as requests, and rustc reads a pipe of its own (below). Only a make-style
      tool that a job's command runs itself reads the job's pipe (`MAKEFLAGS`).
    - A process of a job whose make-style tool reads tokens from a pipe, as a
      compile's rustc does, gives the tool a pipe of its own in the pool's
      folder, which it joins to the pool over the pool's socket as a part of the
      job (`part`, naming the job's pipe and the part's), and keeps the
      connection open while the tool runs. The pool serves the part's pipe as it
      serves the job's, after the job's own, and counts the tokens it handed
      through it as the job's. A new part gets one spare token, and more as its
      readers take them. When the connection closes, however the process ends,
      the pool counts every token it handed through the part's pipe as free
      again, those its readers kept included, and deletes the pipe.
    - A job's compiles do not read their tokens from the pipe. The compiler
      wrapper of each crate that a cargo run compiles asks the pool over its
      socket for one token, naming the job's pipe (`BUILDS_TOKENS`), once it
      holds the crate's compile lock, and waits until the pool answers
      `granted`. The pool grants the waiting requests of the oldest job first,
      before it hands that job's pipe any token, and counts a granted token as
      the job's. The wrapper gives the token back by closing its connection when
      the compile ends, and the kernel closes it when the wrapper is killed. So
      when an older and a younger job's cargo run at once, the older job's
      crates get the tokens first, whatever the younger job's cargo has started.
      A call that compiles no crate, such as cargo's `rustc -vV`, takes no
      token. With `BUILDS_TOKENS` unset, or with no pool socket beside the job's
      pipe, the wrapper compiles with no token. A compile that may go to another
      Mac waits for that Mac's token at the same time, as a placement in its
      pool, and ends its request here when it goes, or its placement there when
      it stays.
    - A try (`try <protocol> <pipe>`) asks for one token that the pool grants
      only at its next look: it grants a job's tries after the job's waiting
      requests and before it hands the job's pipe any token, while tokens are
      free for the job, and answers every other try `busy` at that look. A
      granted try holds its token as a request does.
      `builds token --test-threads` takes a test program's extra tokens so.
    - A request asks for a count of tokens, which the pool grants all at once,
      never part of them, so two requests that each need most of the pool never
      wait on each other. A request that needs more tokens than are free stops
      the hand-out: no younger job's request, pipe or placement gets a token
      until it is granted, so it is never passed over. The pool refuses a
      request that needs more tokens than it has.
    - A request names its lender: the request of the `builds token` whose
      command started its process (`BUILDS_TOKEN_LENDER`), which only waits for
      that command. The pool lends the request the lender's tokens that no other
      request of its borrows, and the request waits only for the rest; one that
      borrows all it needs is granted at once, in a full pool too. The borrowed
      tokens count once, as the lender's. When the borrower ends, they go back
      to the lender, which lends them at once to its requests that wait to
      borrow. When the lender ends first, as when its `builds token` is killed,
      the borrower borrows from the lender's own lender the tokens the lender
      borrowed, and keeps the rest as its own until it ends. A waiting borrower
      that then needs more tokens than the pool has is refused.
  - An install that changes the pool's code or protocol never stops a pool with
    a job or a placement: the job speaks one protocol, and the new pool would
    refuse it. The install is pending until no app build of the earlier builds
    runs (Installing, below), since an app build joins the pool for each of its
    steps. Its waiter then takes an exclusive lock on the pool folder's
    `replacing` file and waits until the old pool has no job or placement,
    saying so in `pending-install.log`; only then does it put the new builds on
    PATH, stop the old pool, start the new one and release the lock. The jobs
    that run meanwhile compile through the earlier builds' programs. A job that
    finds the lock held waits for it, then runs the installed builds in its
    place, which join the new pool; a placement in a pool whose lock is held
    ends, so the job starts on another host, or on the first, where it waits. No
    pool or job speaks two protocols.
  - A job whose pool starts again, as when `builds token-pool size` starts the
    pool with another count or the pool crashes, carries on and fails nothing.
    The old pool, which the service manager stops with SIGTERM, writes the
    tokens it handed each joined job (in its pipe or read from it by its
    processes) to `.token-pool/handed.json`, and the new pool reads the file
    when it starts. Each job joins the new pool again with its pipe and its
    start, keeps its place in line, and the new pool counts those tokens as the
    job's, and each part joins it again with its pipe and keeps the tokens the
    old pool handed through it. A compile that holds a granted token tells the
    new pool with a `keep`, which the pool grants at once and counts as the
    job's, and so does a `builds token` that holds its tokens; a keep says how
    many it borrowed and from which lender, and the new pool counts them once,
    as the lender's, whichever of the two keeps first. The handoff file also
    names each lender whose loans moved to its own lender when it ended, so a
    keep that names it borrows from that lender. A request that waited asks the
    new pool again. A joined job joins again for as long as it runs; a job that
    starts while no pool answers, and a request, try again for 30 seconds from
    the moment a pool last had them, and only then fail. A pool that crashes
    writes no file, and the tokens its jobs' processes held then are no job's in
    the new pool until they come back. The pool binds its socket beside its path
    and renames it onto the path, so a socket is there at every moment.
  - The pool hands out no token while macOS's memory pressure level
    (`kern.memorystatus_vm_pressure_level`) is not normal (1), and takes back
    each token that a process gives back meanwhile; a process that holds a token
    keeps it until it ends. On Linux the pool reads the level from the memory
    available, as the host probe does. A pool that cannot read the level hands
    out no token and logs why.
  - The pool logs to `~/Library/Logs/builds-token-pool.log`
    (`~/.cache/builds-token-pool.log` on Linux), which it starts again past 16
    MiB, keeping the last one beside it: a line for each job that joins and each
    that ends, with the tokens its processes held on average, also while an
    older job was joined, the most they held at once when the pool looked and
    how long it waited for a token; a line each time the memory pressure leaves
    normal, with the tokens jobs' processes took in the 10 seconds before, net
    of those they gave back, by job; and a line each minute that a job was
    joined, with the tokens jobs held on average and how long hungry jobs
    waited, followed by a line for each joined job, the oldest first, with the
    tokens its processes held on average and how many of its requests waited on
    average.
- Live builds runs under one rule, named by the first line of the file
  `live-rule` beside the lists' folder, or by the default name when the file
  does not exist: `devices-1`. Each operation, such as placing an app build,
  reserving a step's place or a simulator round, reads the file when its ask
  starts, and a job keeps the rule its ask read while it waits; an edit applies
  to the next ask. A word sets one setting: the simulator devices each host that
  keeps devices keeps booted, which its jobs use (`devices-N`;
  `builds simulator devices <count>` writes it). A file that names no rule fails
  every job that reads it, naming the file. `before-2026-12-08` names the rule
  builds ran under before 2026-12-08. The installs that took the booking of
  cores and memory, and the counts of app checkouts, out of builds' state took
  the words of those settings out of the file too, and kept the file's other
  words and lines.
- A step of an app build and a `builds cargo` run of its own install the
  checkout's toolchain, run its prepare programs and put its tools in place
  before they reserve their place, so they hold no place and no core token while
  they wait for the locks of that work, and the `builds cargo` runs inside a
  step do none of it again. `builds app-build` does it once for a checkout,
  before the first step it admits that its store of kept outputs does not
  already serve.
- builds keeps one record for each host of the things on it that one job at a
  time holds: each of its simulator devices by name, its windows and its Gradle
  daemons, and of who holds each. A job asks the record once for the things it
  uses (a simulator device, the windows or the Gradle daemons), gets all of them
  at once on one host or waits holding none, and holds them until its last
  process exits. Every Gradle step shares the Gradle daemons, and only the
  builds daemon's stop of idle ones holds them alone. An app build's step runs
  Gradle, and uses the Gradle daemons, only when a `runs gradle` line of
  `.app-build` says so, since builds cannot tell a step's build tool from its
  script: bae's Android bridges run cargo, so they wait for no stop of the
  Gradle daemons. A `runs` line names steps by their names, test lines as
  `test:<app>[:<name>]` and shots lines as `shots:<app>`, with their tool
  (cargo, xcodebuild, gradle or script), the job the step counts as in the lines
  that name the jobs that wait; a step that no `runs` line names runs a script.
  A job that uses none of them gets its place at once, unless builds is paused.
  A simulator or shots step uses one device, whatever the number of its scenes:
  it takes a booted device that no job holds first, then another device builds
  knows, then a new one, among the first `devices-N`; it takes one that is shut
  down, which boots it. A run of a test line that a `no-simulator` line of
  `.app-build` names uses no device: it runs the app on the Mac itself, as bae's
  iOS hosted tests run the iPhone app on the Mac. Such a run stays on the
  build's Mac, as a step outside the simulator does, even on a Mac that keeps no
  simulators: a `here` line for the step that builds what it runs keeps the
  build on this Mac, as bae's line for its hosted tests' step does, since only
  this Mac signs that app. Two jobs never share a device, and two jobs share the
  windows only when both share them. Each thing has its own line: the jobs that
  wait for one thing take it in this order, then by when they began to wait: the
  person's own job, then the builds of items placed first in the queue, then
  every other job. A job passes the jobs ahead of it that wait for things it
  does not use. When a step that ran in a device ends, builds ends the apps that
  run in the device (`simctl terminate` of each) and uninstalls each app that is
  not Apple's (`simctl uninstall` of each bundle id of `simctl listapps` that is
  not `com.apple.*` and has `ApplicationType = User`), so an idle device holds
  only the simulator's own processes and apps, and no data container of a test
  app. A step that ran to its end fails, naming the device, when either fails.
  `builds host list` shows, for each host, how many jobs run there, what holds
  its things and which jobs wait for it, and then, for each Mac's NativeLink
  worker, whether it is connected to the scheduler, how many of its slots run
  actions and its counted resources, as the scheduler lists them.
- A host's record says whether it keeps simulator devices
  (`builds host simulators <name> keep|none`); this Mac always keeps them. A
  step in the simulator of an app build on a host that keeps none runs on this
  Mac, in a copy of the host's worktree at the same commit: builds copies there
  the folders that the repo's `.app-build` names in its `built` lines, sending
  only the files that changed, and brings the step's results back as from a step
  on the host. The worktree's build steps still run on its host, and the builds
  daemon shuts down each device on that host that no job holds.
- `builds pause --why TEXT` holds every new job and `builds resume` ends the
  hold. While builds is paused, each cargo run, app build step and other job,
  except the person's own job (below), waits on its host before it reserves its
  place, and says each minute that builds is paused, by whom, since when and
  why; none fails or times out. A job that runs already finishes.
  `builds agent run` and `builds agent resume` refuse while builds is paused,
  naming the pause. `builds host list` and the dashboard show the pause on their
  first line.
- The person's own job goes first in the line for each thing it uses and waits
  for the thing as any job does: builds never stops or pauses a running job, for
  the person's job or any other. `builds app-build ... --person` and
  `builds cargo --person ...` mark one command as the person's, for each step it
  runs, until it ends; the dashboard's shots runs pass it too. In the token pool
  the person's job stands where it started, as every job does. A person's job
  runs while builds is paused, since the pause holds the agents' work and never
  the person's live build.
- Every job that builds runs for an agent (a cargo run, an app build step and
  the processes of the simulator devices it uses) runs 5 nice values below the
  process that started it, on this Mac and on a host, so the control processes
  (the agents' sessions, `builds fix`, the dashboard daemon and ssh) keep their
  share of the CPU when a host is oversubscribed, whatever nice value they run
  at themselves. When builds boots a simulator device it lowers the device's
  `launchd_sim`, which launchd starts and whose processes inherit its priority,
  by 5 nice values, whoever boots it, since the device stays booted for later
  steps. The processes of the person's own job run at the normal priority.
- Before builds boots a simulator device that `simctl list devices` shows as
  shut down, it deletes the folder
  `Library/Application Support/PRBPosterExtensionDataStore` from the device's
  data (reached through the device's `data` link). The iOS 27 runtime adds about
  300 MB of wallpaper data to it at every boot and never clears it, and the
  runtime makes the folder again. builds never touches the data of a device that
  is not shut down. builds does not use macOS's background class, which confines
  a process to the efficiency cores.
- A step leaves the devices it booted booted, and its Gradle daemon and Kotlin
  daemon running. The next step that leases a booted device skips the boot, and
  a step leases a booted device before any other. A Gradle build starts a Gradle
  daemon when every daemon it could use is busy, so a Mac runs one Gradle daemon
  for each Gradle build that ran there at once, and each later Gradle step uses
  one that is idle. Every Gradle step shares the daemons, and each daemon runs
  until Gradle or Kotlin ends it after its own idle timeout (3 hours for
  Gradle's). An idle daemon holds no core token: each task gives its tokens back
  when it finishes, and the pool frees every token of a job that ends. An idle
  daemon keeps its memory, though, and the pool hands out no token while the
  memory pressure is not normal, so each round, on a host whose memory pressure
  is not normal, the builds daemon stops every Gradle and Kotlin daemon that a
  job of builds started there, when no Gradle step there holds or waits for
  them. While it stops them, it holds the host's Gradle daemons alone in the
  host's record, so a Gradle step that asks for that host waits for the stop and
  then starts a daemon of its own. The person's own daemons, which carry no
  reservation id, stay. A daemon keeps what it resolved from Gradle's cache for
  its next build, so while a daemon that a job of builds started runs on a host,
  the floor there deletes no entry of Gradle's cache (Disk).
- builds keeps exactly the number of simulator devices booted that the person
  sets, one unless they change it, and never boots or shuts one down on its own
  account: no wait, idle time or load changes the number.
  `builds simulator devices <count>` writes the count (the live rule's
  `devices-N`) and keeps each host to it at once: it boots the devices below the
  count that are shut down, making one that does not exist from the type of
  another of builds' devices, and shuts down each idle device above it. A device
  above the count that a run leases shuts down when the run ends.
  `builds simulator devices` with no count prints the count and how many devices
  are booted on each host that keeps devices. The daemon keeps that many booted
  from then on in each round, and boots one that crashed or that a process
  outside builds shut down. A host that keeps no simulator devices has a count
  of 0: the daemon shuts down each device that no job holds. The dashboard's row
  for each host that keeps devices shows "ios sims": the devices booted there
  now and the steps that wait for one now and that the host can take. When the
  daemon cannot boot or shut one down, the dashboard's top bar names the host
  and shows the error until a later round succeeds. When it cannot read the
  hosts or the app builds' records, it changes nothing, and the top bar shows
  that error for every host until a later round reads them.
- builds logs every create, boot, shutdown and delete of its simulator devices
  on each host, with what asked for it: builds, with the job and the reason, or
  another process. Another process, such as xcodebuild, which shuts a device
  down and boots it again when its test process dies, tells builds nothing, so
  the builds daemon compares each host's devices with the states it saw last,
  every round, and logs each change that builds did not make, with the state it
  found and the run that leased the device then.
- Each checkout builds into its own folders on the build volume
  (/Volumes/Builds), and every file a build writes goes there, never to the
  system's temporary folder.
- No build sets CARGO_TARGET_DIR or another CARGO\_\* variable.
- No Mac that builds uses sleeps while builds works on it or for it.
- After every nextest run builds prints the test times, and each repo's nextest
  config fails a test that runs past its limit.
- Bazel builds run their actions through one NativeLink scheduler on this Mac,
  which runs each action on a worker on this Mac or on a Mac host.
- One content-addressed store, which the scheduler serves to every host, keeps
  each action's inputs and outputs by their hashes. An action that any host ran
  before is a cache hit in any folder on any host, so every folder starts warm.
  The store keeps at most 50 GiB of files and 2 GiB of action results, and each
  worker's copy of the actions' inputs at most 10 GiB, each evicting the least
  recently used first, until the build volume's space is measured again once the
  old build machinery is gone.
- Each worker offers 70% of its Mac's cores, rounded, so the agents' sessions
  and the person's apps keep the rest. Each action takes from its worker the
  cores it asks for, and the worker holds it to them, or to one core when it
  names none: rustc, cargo build scripts, make and Rust's test harness use no
  more cores at once than the action asked for. A worker also offers counted
  resources: the simulator devices its Mac keeps booted, and a display, which
  each Mac's display worker offers (App builds and shots). Each action names
  what it needs, and the scheduler runs it only on a worker where that is free,
  the oldest action first. The other actions wait in the scheduler's queue.
- Only this Mac's keychain holds the person's signing identity, so an action
  that signs with it asks for signing, and only this Mac's worker offers it.
- A worker starts no action while its Mac's memory pressure is above normal, so
  a Mac short of memory finishes its running actions instead of compressing and
  swapping for more.
- Each worker logs every action's tool, the cores it asked for and used, its
  wall time, its peak memory and its wait for memory, and a script beside the
  worker sums the log by kind of action, from which the person raises the cores
  and requests.
- Each worker runs every action 5 nice values below its own process, so the
  agents' sessions, the dashboard and ssh keep their share of the CPU when a
  host is busy.
- Each worker runs in the logged-in desktop session of its Mac, so its actions
  reach the simulator and the window server, and gives each action the Xcode
  that the action names. No worker runs an action without that step: a worker's
  environment is not part of an action's cache key, so a result made with
  another Xcode would enter the shared cache.
- The server listens on this Mac's loopback address alone, so it starts and runs
  whether or not the cable to a host is up. A relay on each Mac carries a host's
  connections to it over the cable.

## App builds and shots

- An app build builds a branch where it is needed: builds picks the steps, lanes
  (mac, ios, android) and hosts from what the branch changes, and runs only the
  test classes and the shots of the screens the caller names, plus the classes
  the repo's `.app-build` requires for the paths the branch changes. CI runs the
  full suites.
- builds refuses an app build that names every shot of a lane, except as an
  explicit full run, and a step that only CI runs.
- A step that `.app-build` declares stored (`stored <step> inputs`, `outputs`,
  `env`, `deps`) runs once per key on either Mac: the outputs of a run on the
  other Mac go into the store of the build's Mac too (below). Its key hashes the
  step's command, the git blobs of every file its input pathspecs match at HEAD,
  the declared variables' values and its program's bytes. When the host's store
  (`caches/steps` on the build volume) holds the key, builds puts the kept
  outputs in the checkout, writing only files whose bytes or mode differ and
  deleting files that an output folder or an output pattern's matches hold and
  the kept ones lack, and the step runs nothing. `builds app-build` looks in the
  store before it admits the step on this Mac, so a step whose outputs the store
  holds reserves nothing, joins no pool and waits for no turn. Otherwise the
  step runs, and when it succeeds builds keeps its outputs under the key, as
  clones where the file system makes them. A step whose inputs differ from HEAD
  runs and builds keeps nothing, since its key would not describe what it read.
  A step that read a file of the checkout that git does not ignore and that no
  input covers, as its declared dependency files say, fails, so a key never
  leaves out a file the outputs depend on. The store has no cap: it keeps every
  key until the host's build volume is under its floor, which deletes the least
  recently used keys with the rest of the build output (Disk). A key is used
  when a run keeps it or puts its outputs in place, and a key whose outputs a
  run puts in place now stays.
- An app build is a job of the Mac it runs on, like any other job: each step
  asks the Mac's record for the things it uses, and the step's processes take
  their cores from the Mac's token pool as the job
  `<repo>'s <tree>, step <step>`, which the dashboard's Jobs table shows with
  the agent of the worktree the build is for. A build runs one process for each
  app it builds (mac, ios, android, web), at the same time, and each runs in a
  tree of its own.
- The tree of an app's build. On this Mac, it is the worktree the build was run
  from when that worktree is a side worktree of the repo, on the commit the
  build builds, with no change git sees: the steps build into its own build
  folders on the build volume, and builds never switches it or changes its
  files. Otherwise, and for the runs of the merge base that a branch's shots
  compare with, it is this Mac's job worktree of that checkout
  (`remote-<name>`), which builds checks the commit out in. On the other Mac, it
  is that Mac's job worktree of the checkout at the same commit, which builds
  sets up as for any job sent there: the Mac's `builds setup` makes and links
  the worktree's build folders before any step runs.
- Two apps of one build whose steps write one folder (a `.build-dirs` folder
  whose `lane` field names both, such as BaeKit/Frameworks for mac and ios) take
  turns in a worktree that builds never switches; apps that share no folder
  build at the same time. A folder that cargo builds into (host `target`) names
  no app, and cargo's own lock orders the builds that share it.
- Where an app build runs. A build with a step that stays on this Mac (a `here`
  line of `.app-build`, such as the signed Mac app) runs only on this Mac. Any
  other build may run on either Mac, the iOS app's included: on a Mac that keeps
  no simulators (the M1 has 16 GB and keeps none), its steps in the simulator
  run on this Mac, in a copy of the build's worktree into which builds first
  copies the folders of the app's `built` lines, so that the iOS tests and shots
  here read the bridge and the app built there. Such a build goes to a Mac that
  can show its windows and has at least the floor free, and, when the first of
  its steps that run in its worktree starts now on any (the things it uses are
  free there and no job ahead waits there for one of them), to one of those.
  Among them it waits for a core in each Mac's token pool at once, as that step,
  oldest job first across the Macs, and goes to the Mac where that step would
  finish first (the token pool section above). Its placements then end, which
  frees the token it was granted, since the build may still wait there for
  another build's turn in its worktree and for the worktree's locks; its steps
  join that pool at the build's start, so each gets the next free token before
  every job that started after it. While builds is paused, a build that is not
  the person's places nothing and goes to the Mac whose pool has the most free
  tokens, less the tokens that hungry jobs there wait for, a Mac whose memory
  pressure is not normal last and this Mac on a tie, as it does when no pool
  takes its placement. A Mac that fails the build for a reason that is not the
  code, or that holds a window step another Mac can run now, loses the build to
  the other Mac.
- Which steps move on their own. A stored step (a step with `stored` lines, such
  as the iOS, Mac and Android bridges) that the store does not answer here is
  placed on its own, as a build is: among the build's Mac and the other Mac,
  those where the things it uses are free now when any are, it waits for a core
  in each pool at once and runs on the Mac where it would finish first, in the
  build's worktree there (a job worktree at the same commit), through that Mac's
  own store; then builds copies the outputs its `stored` lines declare to the
  build's Mac. That Mac unpacks them into a staging folder of its store, puts
  them in the build's worktree as it puts kept outputs in place, writing only
  the files whose bytes or mode differ, so an unchanged file keeps its inode and
  modification time, and keeps them in its store under the key that the step's
  inputs have in the build's worktree, as a run there would. So a stored step
  that ran on either Mac is a store hit on both. A step that fails there sends
  nothing back. builds copies each output as the store keeps it: an output whose
  path is a link, such as a worktree's link to its main checkout's copy of a
  file, arrives as the file or folder the link names, and a link inside an
  output folder arrives as a link. A declared output that the step's worktree
  lacks, or whose link names nothing, fails the step and names the output. On
  the other Mac the step's time grows by the copy of its outputs, at the rate
  the link copies (1.7 GB of the iOS bridge's outputs in 2.1 s); a cold worktree
  there adds nothing, as for a cargo run. A step the repo keeps here, one that
  opens windows and one in the simulator does not move on its own. Every other
  step reads the compile tree of the steps before it, such as the dependency
  files Xcode wrote that the screen field check reads, which no line of
  `.app-build` declares, so it runs in the build's worktree, where that tree is.
- A build whose steps change a file of the commit it builds, or add one that no
  ignore rule covers, fails and names the files; in a job worktree builds also
  puts the worktree back on its commit, and in the worktree it was run from
  builds leaves the files as they are. git never counts a link that builds makes
  to a build folder or a tool as a change, at any commit, so a build folder that
  main adds fails no build of an older branch.
- builds records, for each step of an app build, the host it ran on, its wall
  time, and the CPU time and the most physical memory (footprint) of every
  process the step starts, which it reads each second: the step's own processes,
  the app under test and its test runner, the simulator device the step runs in
  and the Gradle daemons it uses. For the device and for the Gradle daemons,
  builds also records the memory they used when the step began and the most they
  used while it ran. For a step whose job has a pool, builds records the token
  time the job's processes held while the step ran, as the pool counted it, and
  the part of it that the step's hold took for the work outside the tokens
  (`app_build_step_tokens`), so the step's CPU time beside its token time shows
  whether it used more cores than it held. The app build prints these figures
  after each step, and `builds item times` shows them beside each step.
- A test or step that runs past the time the repo's `.app-build` gives it fails
  the build. A wait of 3 seconds or more inside a test shows as a stall, even
  when the test passes.
- An XCTest test that has begun and has not ended 30 seconds after its
  `.app-build` time stops the step while the step still prints (the output of
  Swift Testing, nextest and JUnit runs shows no test beginning, so only the
  quiet limit stops a hung test of those): builds samples the step's processes,
  kills the step's process group, names the test, and fails the build, so a test
  that waits on something that never comes does not hold its host's tokens until
  the step's quiet limit. A step that prints nothing for its limit is stopped
  the same way, with the sample.
- A Mac shots scene that waits on something that never comes fails within 90
  seconds, and its failure names the scene and what it waited for, and the run
  goes on to the next scene.
- A build may run tests that open windows on this Mac, where they show on the
  person's screen (decision #485 of project builds).
- An action that opens windows or drives the UI (XCTest UI tests, shots shown in
  a window) asks for a display. Each Mac runs a display worker beside its
  worker, which runs such actions one at a time and no other action, and takes
  one only while the Mac's screen is not locked, no system alert or loginwindow
  dialog covers it, Automation Mode asks for no password, and its lid is open or
  it has another display. Otherwise the action waits in the scheduler's queue
  until a Mac can show windows, and the display worker's log says why its Mac
  cannot. While such an action waits and a system alert or loginwindow dialog
  covers a Mac's apps, `builds fix` notifies the person on this Mac every 5
  minutes and puts a your-step question first on the stack of each project,
  which closes when the dialog ends.
- A build never runs a step that opens windows or drives the UI (XCTest UI
  tests, shots shown in a window) on a host whose Automation Mode asks for a
  password, because macOS then shows a password prompt on that Mac's screen and
  the step waits for it. Such a build takes a host that needs no password, and
  when none does, it takes one and holds its window steps there. A build that
  draws or drives the UI takes the same way a host whose screen is not locked
  and that no system alert or loginwindow dialog covers, and whose lid is open
  or that has another display, when one can.
- A build that waits for a host to show the windows of a step (its screen is
  locked, a system dialog covers the apps, its lid is closed with no display, or
  Automation Mode asks it for a password) leaves that host when another host can
  show windows and has room for the step, and runs its steps again in a job
  worktree on the other host.
- While no other host can run a step that a host cannot (for the reasons above),
  or while Chrome cannot start on the build's host, builds holds the step and
  says why. For a system dialog, builds also notifies the person on this Mac
  every 5 minutes and puts a your-step question first on the stack, which closes
  when the dialog ends.
- When a host lacks a setting that UI tests need (Automation Mode without a
  password, developer mode, or its user in the \_developer group), `builds fix`
  puts a your-step question first on the stack of each project, with the effect
  slows-agents, that names the host and the command that turns the setting on.
  The question closes when a later reading shows the setting on. A reading that
  fails changes nothing.
- A shots run of a branch compares the app's shots with the boards and fails
  only on the pairs the branch makes worse than its merge base with origin/main.
  A pair is worse when it has a finding or a warning that the base's run of the
  same scene lacks. A warning is a difference the checker measures and does not
  call a finding, such as a moved element or another colour. A warning the
  base's run has keeps passing, and so does one that now differs less from the
  board. For each new warning the run names the scene, the warning and the base
  commit it compared with. A scene the branch adds lists its findings and
  warnings without failing.
- When the branch's merge base does not build in a lane, as when the branch
  fixes a main that does not build, the app build says that origin/main is
  broken in that lane and goes on with the branch. The branch's run then lists
  the findings and warnings of each scene the merge base declares without
  failing on them, since the merge base rendered none of those scenes, and
  `builds land` names those scenes. The lane passes or fails on the branch's own
  steps and on its other scenes.
- A warning that an element moved or changed size is new only if the app draws
  the element somewhere else in the window, or at another size, than the base's
  shot does, by more than one pixel. A shot that lines up with the board another
  way than the base's did gives no new warning for an element that stayed. An
  element that moved where both shots draw the same pixels, such as one behind a
  sheet, gives none either.
- A warning that the pictures differ in an area is new by its pixels, not its
  outline: the run fails only when the branch's shot changed there and differs
  from the board where the base's shot did not, beyond the checker's tolerances
  for ink one point from the board's and for edges one pixel from the base's. An
  outline that grows, shrinks or splits over pixels that stayed the same passes.
  A pixel stayed the same when it matches the base's shot at the same place of
  the picture, or at the same place against the board, since the two shots can
  align with the board differently.
- Content that only moved is not new. An area passes when its pixels are the
  base's shot's, each at its own place or at one shift of up to 4 pt across or
  down, and the area differs from the board no more than that content did where
  the base's shot drew it. In a Mac shot, the rows or columns that such a move
  brings into view at a scroll view's edge pass with it, since the app draws the
  same content and more of it shows. Elsewhere, content that comes into view
  from past an edge, which the base's shot did not draw, is new.
- When the branch changes a scene's board, the run compares the base's shot with
  the branch's board and judges the branch's findings and warnings against that
  comparison, so a difference that both shots have from the new board passes.
  When builds keeps no picture of the base's shot, the run says so and judges
  the scene against what the base found on the old board, where an area passes
  only inside one of the base's areas that differs at least as much.
- The checker compares no text whose frame has no width or no height, in a board
  or a shot, since nobody can see it. A list item that has scrolled out can
  leave such texts in a shot's element list, and they add no finding.
- The checker also compares each shot's picture with its board's and warns for
  each area where they differ, including what a button, field or other control
  shows inside its box, such as a placeholder or an icon. The picture comparison
  leaves out each text that the checker compares as an element of its own.
- The checker gives no area warning when each pixel that differs lies within one
  point of the same ink in the other picture and the area differs by no more
  than a colour rounded by a level or two on average. Two renderers draw the
  same glyphs and shapes up to a point apart, heavier, lighter or rounder at
  their edges. Content that moved more than a point, another colour, or another
  word still warns.
- In an iOS shot, the checker compares no colour and no picture area inside a
  system menu, which iOS fills with a translucent material that takes its
  colours from what is behind it. It compares the menu's rows, their words,
  places and sizes as it does elsewhere. Where the base's shot had such a menu
  and the branch's does not, the base compared nothing, so a difference there is
  seen for the first time and is not new.
- A run that a new warning fails says how to record whether that kind of warning
  in that scene is real (it should be a finding) or noise (the checker should
  not warn), with `builds shots warning-call`. builds keeps each call, with the
  warnings it is about, in the database of the caller's project. Whoever changes
  how the checker warns reads the calls of every project with
  `builds shots warning-calls`. A call changes no run's verdict.
- An iOS shots run uses one simulator device and launches the shots host app on
  it once. The app shows the run's scenes one after another. Before it shows the
  next scene, it closes the scene's windows, drops the scene's view state and
  dressing, and waits for the keyboard to go down, so no shot contains anything
  of the scene before it. A scene that fails gives its reason and the run goes
  on to the next scene. When the app stops answering, the run launches it again
  for the scenes it has not shown. When the UI test's own process ends and
  xcodebuild starts the test again, the run fails at once and names the scene
  the test was on.
- A Mac or iOS shot draws a focused field with no text caret, as its board does.
  The field keeps the focus, and an iOS shot keeps the keyboard up. The caret
  blinks, so two shots of one screen would otherwise differ where it shows.
- The Mac shots host drops every key press, click and scroll that comes from the
  person's keyboard, mouse or trackpad, so that nothing the person does at the
  Mac changes a scene. A scene's window is key and takes the keyboard while the
  app is not active.
- The Mac shots host draws every scene in a panel that becomes main, and key
  unless a sheet or alert over it takes the key, without making the app active,
  so AppKit draws each control and the window's frame as the app's front window
  shows them in use, such as a focused field's selection in the accent colour
  and coloured window buttons. AppKit can take main or key from a window after
  giving it, so the host takes the shot only once the display has drawn the
  window main and its top window key, and asks for each again when it is lost. A
  scene drawn as an inactive window gets a panel that the host leaves neither
  key nor main, as macOS draws a window behind another app's window. A scene
  shown in its window gets a titled panel on the shot display, which the window
  server captures with its title bar and toolbar. A component scene, and any
  other scene with no window, gets a borderless panel past the edge of every
  display, and the host draws the scene's view alone into a picture.
- A Mac shot shows a system sheet that hangs from a panel over the scene's
  window, such as an app's modal layer, with its shadow, as it shows a sheet on
  the window itself. A Mac shot shows a sheet that hangs from another sheet the
  same way, with its shadow over the sheet under it. The top sheet takes the
  keyboard.
- A Mac shot of a sheet that another window drawn over it covers whole, such as
  a sheet that a larger nested sheet covers, counts the covered sheet as shown,
  though macOS marks it occluded. A window that is off the screen for any other
  reason fails the scene.
- A Mac shot shows a macOS system alert as the screen shows it. macOS draws the
  alert in a glass window of its own, and the Mac shots host captures that
  window with the scene's.
- The Mac shots host captures a scene's window at the place where the window
  server shows it, so a window that the host has just moved onto the shot
  display is captured there.
- No agent draws a board or takes a shot itself: it asks builds for the picture
  with `builds shots picture`. builds gives the picture from any cached run of
  the commit that took the scene, and runs an app build only when none did.
  builds refuses a scene that the commit declares no shot of.
- Before an implementing agent lands a branch that changes a screen, it opens
  the pictures of a sample of the scenes the branch changes, and its report
  names them.
- `builds land` refuses a branch that changes an app until a passing app build
  of the branch's own files covers each lane it changes, with every shots prefix
  the branch's app builds ran, unless someone recorded why the branch drops a
  prefix. The shots a build takes at the merge base, to compare with, add no
  prefix, unless the build never checked out its own commit. Nor does an app
  build that `builds shots picture` ran to make a picture.

## Commit checks

- A repo's `.checks` declares its pre-commit hook's checks. The hook runs only
  formatters and static checks on the staged files, and refuses a staged file
  that also has unstaged changes.
- `builds checks run --since` checks a whole branch without moving HEAD.
- While the hook's lines, or those of `builds checks run --since`, run, the run
  holds tokens of its host's pool for the cores they keep busy, as the cleanup
  does (Builds): it joins the pool as the job `builds checks in <worktree>` and
  holds a token for each core that its lines' processes used over the last 5
  seconds, apart from each process that joined the pool as a job of its own,
  such as a `builds cargo` run, and the processes below that. Each line starts
  as it did and never waits for the pool or a token.
- `builds land` runs the checks that read the whole tree, and the compile check,
  on every landing.

## Review

- Each implementing agent reviews its branch with `builds review` before it
  lands it. One reviewer per group of rules reads the committed changes since
  the last review. A rebase that keeps every line the branch changes keeps its
  review.
- A reviewer reads the definitions of what the changed lines call and the
  callers of each function the change adds or changes, and judges whether the
  change fits them. It raises a finding on the changed line when a value the
  line assumes bounded is not bounded by a caller, or the line breaks a callee's
  contract.
- A review checks code and whether text is accurate, never word choice, grammar
  or style. The person reviews copy by hand.
- A review reads design files only under the rules about how a screen, board or
  component looks (decision #364), and capture files only under the rules about
  shots (decision #397).
- Translation files, the files of an app's text in every language that the
  project file names, go only to the text and copy rules, never to a code
  review, even to a group with an open finding there (decision #1190).
- One reviewer call reads at most 1,000,000 bytes of diff. The limit is a
  safeguard (decision #1190): a diff too large for one reviewer's prompt holds
  what no code review should read. When a review would go over it, builds starts
  no reviewer and asks the person on the decision stack, naming the files that
  make the review too large, and `builds land` takes none of the branch's
  commits until the person answers. The person's answer has the branch reviewed
  with those files. When the person drops the question instead, the branch stays
  unreviewed and unlanded until it changes. No agent raises the limit, splits
  the diff or works around it.
- A change that only moves or renames code, regenerates files or applies a
  codemod lands with no reviewer once its agent names the check that covers it,
  while its net change stays the same.
- A group that reads one file per reviewer call lists each open finding in one
  call only: the call on the finding's own file, or the group's first call when
  the change has none. The reviewer opens any other file a fix changed.
- A reviewer must give each open finding it holds exactly one verdict. When its
  answer gives a finding none or two, builds keeps the verdicts that are right
  and asks the same reviewer once more about only those findings, dropping both
  verdicts of a finding given two. The group fails only when that second answer
  is wrong too, or when the first names a finding builds did not list or keeps
  one open with no reason.
- builds drops a finding whose quoted rule clause or code it cannot find in the
  rule or on a changed line, and records why.
- Only the project's judge and the person settle a finding, never the agent
  whose branch has it and never the coordinator. A judge settles none of the
  findings of a review it ran.
- An agent may dispute a confirmed finding once. Only the person allows a
  confirmed finding to land as it is.
- builds audits a sample of landed reviews for findings they missed, and makes a
  backlog item for each audit's confirmed findings (decision #743).

## Landing

- `builds land` is the only way an agent puts work on main. It lands from the
  claimed worktree whose branch has the commits.
- Before it fetches anything, land refuses: uncommitted changes, an unclaimed
  worktree, a branch with unreviewed changes, unsettled or open findings, an app
  change no app build covers, and a board edit whose shots no passing app build
  of the branch ran.
- Before it fetches anything, land also refuses a landing that undoes lines that
  another landing put on main after the branch began, such as a rebase whose
  conflict took the branch's old side, unless a message of the landing's commits
  names the landed commit by its subject or its id. Land names each landed
  commit the landing undoes, with its files. When git keeps no record of where
  the branch began, land says that it cannot check this and lands.
- Land runs the whole-tree checks and the compile check on the result, and
  pushes nothing when one fails. When origin/main moves meanwhile, land fetches
  and tries again.
- After the push, land closes the items it names, releases the worktree when
  nothing is left to land, and fast-forwards the main checkout.

## Board edits

- A board edit is part of an item's branch like any other change. A board edit
  draws the design its item's brief or plan names: a board, or the decision that
  records the person's OK of a scratch board, which they gave the design session
  while they worked on the design with it. When the item names no design, the
  design session picks one, names each choice in its report and asks the person
  nothing; the person reviews the landed boards. A board edit that the project's
  rules have an agent make without the person, such as one that makes a bae
  board agree with its app, cites that rule instead.
- `builds land` takes a branch that edits a board only when a passing app build
  of the branch ran the shots of each board it edits, in each lane that has
  them.
- A board edit that draws a component state that no row of the component's
  preview shows adds that row to the preview (decision #391).
- Nothing publishes the designs to claude.ai until the person asks.

## Fixes and the dashboard

- When an agent ends, the coordinator keeps work moving: it starts ready work,
  unblocks stopped items and answers agents. builds produces no report of what
  is stuck; the dashboard shows the state of the work.

- builds runs `builds fix` every 5 minutes, and a dashboard that restarts runs
  it 5 minutes after the last run. It makes each fix that needs no judgment call
  and writes one line for each to `fixes.log` in builds' caches folder; it
  prints nothing and never runs sudo. The fixes are: releasing a claim that
  nothing holds (no item runs there, no commit origin/main lacks waits, no file
  is uncommitted and no `git commit` runs), releasing the claim of a worktree
  that holds nothing origin/main lacks and that nothing has moved for 2 hours
  and stopping the item marked running there, fast-forwarding each project's
  main checkout, ending the reviews whose change landed or whose branch is gone,
  telling each judge of the findings that wait and starting a judge for a
  project that has none, asking a host under the free-disk floor for a cleanup,
  deleting the run folders of ended runs, stopping the processes whose caller is
  gone and whose only work is what they print, loading again each NativeLink
  server or worker job that launchd has loaded with no process, and putting a
  your-step question on the stack for each Mac that lacks a setting that UI
  tests need.

- `builds fix` reads every claim whole. When it cannot read one, it releases no
  claim that depends on the claims and says why in its log. The dashboard says
  the same while its daemon has not read a claimed worktree yet.

- `builds fix --stop-junk` reads the process list when it runs and stops each
  junk shell it finds, a shell that waits or polls for another process instead
  of doing work, and no other. It prints a line for each. Idle shells are never
  stopped.

- A session becomes a project's coordinator with `builds coordinator listen`, in
  place of any earlier one. builds sends each coordinator whose session runs a
  message for each implementing agent of the project that ends with items that
  did not land. When a run of `builds fix` fails, the dashboard shows why at its
  top until a later run succeeds. While a project has open work for the
  coordinator outside the backlog and no coordinator session runs, the
  dashboard's Waiting on you says the project has no coordinator.

- The coordinator proposes an improvement only when the records show the same
  waste more than once, how much time it cost, and its cause, confirmed in the
  code or the logs. With any of those missing, it proposes nothing, and it never
  proposes a workaround for a cause it has not found.

- An improvement must not break what works: it keeps its area's tests passing.

- When the cause lies in how a whole area works, such as admission, disk or
  build placement, or several findings share an area, the coordinator writes a
  plan in plans/ with its layers, not one-off items. A plan whose change the
  area's measurements prove better than today's rule goes ahead with no
  approval. A plan that rests on a choice no measurement settles goes to the
  person first, on the stack.

- The dashboard rereads a checkout's facts only when a change can have changed
  them, 300 ms after the last change, and never on a timer.

  - A change in a repo's common git dir marks only the branch and commits of
    each of the repo's checkouts, and rereading them runs no `git status`. The
    file stream reports the folder a file changed in, so a change to refs/ or to
    a file directly in the common git dir (HEAD, packed-refs, FETCH_HEAD,
    ORIG_HEAD, a lock file) marks them, and a change to logs/, objects/ or
    worktrees/ marks nothing.
  - A worktree's `git status` runs when a file of its own tree or a file of its
    own git dir changed, when the stream lost events, when the dashboard first
    reads the worktree, and when a read of its branch and commits has no earlier
    successful read of the worktree to keep the files count from.

- The dashboard, at http://127.0.0.1:7787/, shows one row for each host (this
  Mac as local, then each other host), its figures in columns that line up from
  one host to the next: its name and core count, its load, the share of all its
  cores in use over one second as the host sampler's last round read it, the
  share of the Rust compiles that reached its sccache server in the last hour
  that sccache answered from a cache (the figure leaves out each compile that
  the hit store answers, since such a compile never reaches sccache), its memory
  pressure level (normal, warn or critical), the memory its compressor takes of
  its total, the pages it swapped per second over the last minute and the free
  space of its build volume (a Linux host shows no compressor or swapping), in
  one band with the title, side by side while the band has room for them and one
  under the other when it has not; a Needs attention box, closed until the
  person opens it, with the count of its rows, that lists leftover work and each
  held or kept worktree; the jobs table; under a Worktrees heading, each repo's
  worktrees; and the lists. The jobs table is one table with a row for each job
  joined to a host's token pool, each job placed in the pools of several hosts
  and each job that waits in the ledger for a host, in two nested layers of
  groups. The outer layer is a group for each host, in the pools' order, then
  one for each set of hosts that a waiting job names, joined by "or" (such as
  "local or m1"). The inner layer, in each host's group, is a group for each
  state, in this order: running; starting, for a placed job that a pool granted
  a token, until it joins that pool; waiting, when it holds no core and wants
  one. A group's header names the host or the state and counts its rows, and a
  host or state with no rows has no group. In a group each project's rows are
  together and oldest first within it. A row shows the project (the one a
  worktree's claim names, else the one project that holds the job's repo, else
  other, and other for a worktree whose lists the dashboard cannot choose), the
  agent (the worktree), the job (the command or step, with no path), the cores
  its processes hold and how long it waited (so far while it waits, else before
  its first core). The host and the state are in the group headers, not in
  columns. The job's text wraps within its column, so the table keeps the width
  of its panel at any text length and every column stays visible; the Jobs
  heading's row draws each host's cores as one cell per core, filled for each
  core a job holds, with the count held of the total. Every app build shows in
  the jobs table, one row for each step that runs or waits. A waiting job's
  record in the ledger carries, for each of its hosts, the reason its latest
  look found (as for the reasons above); the job rewrites the record when one of
  these changes, and leaves it as it is after a look that changes none. The
  dashboard's buttons that change state work only from this Mac.

## Shared compile cache

- Each Mac runs one sccache server, whose disk cache holds the crates that Mac
  compiled. When the person records a cache server
  (`builds host cache-server <name> <address>`), every Mac's sccache server also
  reads and writes that host's cache as a second level, so a crate that either
  Mac compiled is a cache hit on both. The address is the one the Macs have on
  the cable between them.
- The cache server is a WebDAV server on one Mac: Apple's httpd with mod_dav,
  run by a launchd job that `builds install` and `builds host setup` write and
  load there. It listens only on the recorded address and stores each entry as a
  file in `caches/sccache-shared` of the host's build root. `builds install` and
  `builds host setup` give each Mac's sccache server the cache's address.
- A compile does not wait on the shared cache. Each Mac runs two sccache servers
  over its one disk cache folder: one whose cache has the shared cache as its
  second level, and one on port 4228 whose only level is the disk. Each file
  that one server writes is a hit for the other, and each server counts only the
  files it knows against the size cap, so together they may keep up to twice the
  cap. At the start of each run that compiles Rust (a cargo run, an app build, a
  job on the other Mac), builds sends the cache server one HTTP request with a
  limit of 200 ms. The run compiles through the first server when the server
  answers and through the second when it does not, as when the server is stopped
  or the cable is unplugged. builds keeps no state of the answer, so the shared
  cache comes back for the first run that starts after the server answers. A run
  that loses the shared cache while it runs waits at most 1 second (sccache's
  read timeout, which the first server's job sets) for each compile that finds
  no hit on the disk, and the first server starts without asking the shared
  cache first.
- A host at an IPv4 address that accepts no connection on ssh's port within 1
  second counts as down at once, for placement, instead of after ssh's 10
  seconds.
- The cache keeps each file until the host's build volume is under its floor;
  then the floor deletes the cache's files with the rest of the volume's build
  output, the least recently used first (Disk). A file's access time says when a
  compile last read it. `builds status` on that host and
  `builds host cache-server` show the cache's size, its number of files and the
  bytes last used over 1, 6 and 12 hours ago.
- builds reaches a host at the target recorded with `builds host add`; for the
  host that the cable joins, the target holds the cable's address. A Linux host
  takes no part in the shared cache.

## Disk

- builds keeps every build's output, so that each folder on each Mac starts warm
  and stays warm, and deletes build output only when the build volume has less
  than its floor of 30 GiB free. Then the cleanup's floor deletes build output,
  the least recently used first, until the volume has the floor plus a margin of
  20 GiB free. Under the hard floor of 10 GiB, builds refuses to start a build
  rather than let it run out of space halfway. The last bullets of this section
  name what else the cleanup deletes.
- Before the floor reads the free space, and after each batch of its deletions,
  it deletes the clone store's files that no other file is a clone of, so a
  deletion that frees nothing reads as freeing nothing, and the floor deletes no
  more than the volume lacks.
- The floor deletes in this order, each step only while the volume has less than
  the floor plus its margin free:
  - the build roots of checkouts that are gone;
  - among what no claim, agent or job holds, the least recently used first: each
    DerivedData entry; each file of the shared compile cache and of the compile
    mirrors; each key of the step store and record of the hit store, unless a
    run reads it; each shared cache's entry; and in each side or job worktree,
    free side worktrees included, each of cargo's build copies, each Xcode tree
    or SwiftPM build inside a build folder, and each build folder that holds
    neither;
  - what is left of those worktrees' build folders, each folder whole, the least
    recently written first;
  - the Bazel output bases of the free side worktrees, each whole, the least
    recently written first;
  - each free side worktree, retired whole with what is left of its build root,
    the least recently built first, so a shortfall smaller than a worktree takes
    the worktree's oldest builds and leaves the worktree;
  - the first two steps again in the side and job worktrees that a claim, an
    agent or a job holds.
- The floor never deletes what something wrote or used in the last 30 minutes,
  what a build or a process uses, sccache's cache, or a main checkout's builds,
  which the person runs and tests. A main checkout's builds include each
  DerivedData entry whose `info.plist` names a workspace in that checkout. When
  everything left is one of these and the volume is still under the floor, the
  floor warns and names the biggest folders.
- App build placement passes another Mac over for its disk only under that
  floor, the same figure under which `builds fix` asks that Mac for a cleanup.
- Each host's cleanup service runs a cleanup every 6 hours, at the same times of
  day (0:00, 6:00, 12:00 and 18:00), and whenever a builds command asks for one.
  An install that loads the service again moves none of those times. A Mac that
  slept through one runs the cleanup when it wakes, and a Linux host that was
  down through one runs it once it is up; a Mac that was shut down through one
  runs the next.
- A checkout whose `.build-dirs` does not read, such as a worktree on a commit
  from before the file's format changed, stops no cleanup: the cleanup says so,
  leaves that checkout's build folders alone, and prunes every other folder and
  store. It records the folders it left alone, and the cleanup service's state,
  which `builds prune` and a build stopped under the hard floor print, names
  them until a cleanup leaves none alone.
- A worktree whose build root a process still uses stops no cleanup. The floor
  retires the worktree, says the root is in use, and goes on; a later cleanup
  deletes the root as the root of a gone worktree. `builds retire` by hand fails
  instead, and says the same.
- builds never replaces a shared cache with an empty folder. When the build
  volume is under the floor, the floor deletes the shared caches' entries, the
  least recently written first: a module version's downloaded files, a
  transform's workspace, a build cache entry or a distribution of Gradle's; a
  content file, an index bucket, an npx package or a log of npm's; a NuGet
  package version; a SwiftPM repository mirror or downloaded artifact; a folder
  of Xcode's compilation store; and a Swift packages folder. Each is an entry
  that its tool fetches or makes again when it finds it missing, and the rest of
  each cache, such as its settings, databases, journals and lock files, stays.
  An entry that a process holds a file in, whose lock a writer holds, or that
  something wrote in the last 30 minutes stays, and so does every entry while
  any build runs on the host, since a build may read in a later step what an
  earlier step fetched, and every entry of Gradle's cache while a Gradle or
  Kotlin daemon that a job of builds started runs on the host. sccache keeps its
  own cache under its cap of 30 GiB, and the floor deletes none of it.
- The review texts and the web pictures each stay under their cap as they grow,
  with no cleanup: before a writer puts a unit in the store, it deletes the
  store's least recently used units until the store and the new unit fit, and
  puts the unit in place, in one operation that no other add of the store runs
  beside. A review run whose text a command reads stays while that happens, and
  the next least recently used goes instead. A web picture stays only until
  newer ones fill the cap: the agent that asked for it reads it by its path
  later, and builds cannot tell when. A unit larger than the cap is not kept.
- The shots runs and pictures of each repo keep their cap in the cleanup, which
  deletes their least recently used runs, pictures and app source trees' shots
  while the repo's folder is over its cap. A shots step reads earlier runs, such
  as its base's, by path while it holds the folder's lock shared for the whole
  step, so a run is safe to delete only while no step holds that lock, which a
  step that adds a run never sees.
- Besides the floor's deletions, the cleanup deletes, whatever the volume's free
  space, only what nothing references and what no later build reads:
  - what nothing references: the build roots and the Bazel output bases of
    worktrees that are gone, cargo's git checkouts that no `Cargo.lock` pins,
    the installed tool versions that no checkout names, the clone store's files
    that no other file is a clone of, and what a writer left half made;
  - what no later build reads: build output in the temporary folders that
    nothing wrote to for 30 minutes, the temporary folders of tests and Swift
    tools older than a day, the scratch entries of ended Claude Code sessions,
    the lock files that no run took for a day, and the shots runs and pictures,
    review texts and web pictures over their caps (above).
- One cache of build output keeps a cap whatever the volume's free space:
  sccache keeps its own disk cache under 30 GiB. The shared compile cache keeps
  each file until the floor deletes it. The cleanup deletes no other build
  output for its age or its size.
- Disk is never a question for the person: under the floor, the coordinator
  starts no new work until builds frees room.

## Installing

- A landing in agent-instructions installs builds from the main checkout's
  committed HEAD, on this Mac and every host.
- An install never stops or restarts an app build, except one that a host holds
  because it cannot show windows (below): each other one ends on the builds it
  started with.
- Each builds service that the service manager runs, the token pool and the
  cleanup, runs a copy of builds in a folder named for what it runs:
  `~/.local/lib/builds-services/token-pool/<the pool's code>/builds` and
  `~/.local/lib/builds-services/cleanup/<builds' version>/builds`. An install
  writes each copy once and never writes over it, because launchd keeps a code
  requirement for a job's program, which goes stale when the program's file is
  replaced and then keeps the job from starting. An install loads a service
  again only when its job's file changed, which happens when the copy's folder
  changes, or when the manager has not loaded it (and the token pool also when
  no pool of its code answers), and removes the copies of the service's other
  folders once the job runs the new one.
- `builds install` installs the NativeLink server, this Mac's relay and its
  worker, and `builds host setup` a host's relay and worker. The NativeLink
  release and its scripts go in one folder,
  `~/.local/lib/builds-services/nativelink/<release>-<the scripts' hash>/`,
  which an install writes once and never writes over. Each job runs Apple's bash
  on the scripts through a link beside the folders, which names the folder of
  the installed builds, so a job's file never changes with the folder. An
  install restarts a job only when its job file, its config, the files of the
  folder that its process runs (the release and run.sh for the server; run.sh
  and the relay script for a relay; the release, run.sh and the action scripts
  for a worker) or, for a worker, the Mac's installed Xcodes changed, and an
  install that changes none of them reloads nothing. A change to the worker's
  scripts drains and restarts the workers alone, so the server and the actions
  it tracks keep running. An install removes each other folder once no job runs
  from it.
- An install never stops a worker that runs an action. It tells the worker to
  take no new action, says that it waits for the worker's running actions, and
  loads the new worker once they end; no other worker starts on that Mac
  meanwhile. Once this Mac's jobs run and the server answers, the install writes
  the client settings, the `.bazelrc` lines of the `remote` config, to
  /Volumes/Builds/nativelink/READY.
- `builds simulator devices <count>` gives each Mac's worker its new simulator
  count in the same way.
- An install that keeps every store's schema and the format of the stored state
  moves nothing and waits for no builds command, unless it replaces the token
  pool because the pool's code or protocol changed and a pool runs: it is then
  pending like an install that moves a store, and its waiter waits for the old
  pool's jobs too (the token pool section above).
- An install whose schemas only add to the stores' moves the stores at once,
  waits for no builds command and starts no waiter. A schema only adds when
  every table, column, index, foreign key, `CHECK`, view and trigger of the
  store is in the new schema as it is, and the new schema adds only tables,
  columns after the old ones that a write may leave out (nullable or with a
  default), and indexes that refuse no write. builds decides it by comparing the
  store's schema with the new one, never from a flag that the change sets. A
  builds program opens a store whose schema only adds to its own, so the earlier
  builds goes on reading and writing a moved store as before.
- An install that moves the stored state, or changes a store in another way (it
  renames, drops or retypes what the earlier builds reads or writes), returns at
  once and leaves the earlier builds on PATH, so a landing never waits for it.
  Its waiter closes the app builds gate when it starts and waits until no app
  build or `builds build-app` of the earlier builds that ran then is left; an
  app build that starts after that waits for the install, prints one line that
  says it waits for the pending install and since when, and then runs the
  installed builds, so the waiter never waits for it. Every hook run, review,
  landing and other command starts and runs on the earlier builds meanwhile.
  Once no app build is left, the waiter waits for the hook runs, reviews and
  landings that would write the lists with the earlier version, and those that
  start meanwhile wait for the install. A later install that moves a store or
  the state replaces the earlier one, and its waiter runs once the earlier
  waiter ends. When the waiter fails, `builds land` says so until an install
  succeeds.
- An app build that holds a step because its host cannot show windows waits for
  a person, not for its own work, so an install never waits for it: the waiter
  wakes the app build, which ends at once and says to run it again once the host
  shows windows or the install ends.
- One format stamp covers the state that builds processes write for each other:
  the core ledger, the hosts file, the records of the apps' builds, and every
  other file a running builds reads that another builds process writes. Each
  process that reads that state holds a use of the install gate for its whole
  life; an app build holds one for the processes that build its apps, and a
  builds command that an app build's step runs, such as its `builds cargo`, runs
  under that use and never waits for an install that waits for the app build,
  even when a script cleared its environment. When an install changes the
  format, its waiter also waits for each other use of the state, such as a cargo
  run, once no app build is left. A process that waited for an install runs the
  installed builds in its place, since it did nothing yet; a process that finds
  the state in another format with no install to wait for fails and says to run
  the command again. The diagnostics `builds fix`, `status` and `du` hold no
  use, so they can show what an install waits for, and they fail on a state in
  another format. An install moves each host to the format too:
  `builds host setup-here`, which install runs on a host, stamps the host's
  state with the program's format before it reads any state, so a host whose
  state has the earlier format takes the new builds.
