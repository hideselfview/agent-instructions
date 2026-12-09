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
  file for minutes and loads the Mac's disk, which no booking of cores and
  memory limits. The refusal tells the agent to search the folder that holds
  what it looks for.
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

- builds hands an agent a side worktree with a fresh branch from origin/main,
  and claims it for the agent so no other session takes it. Two agents never get
  the same worktree. A new worktree starts from a clone of a warm checkout's
  build that no build uses, or cold when every one is building; it waits for no
  build.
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
  names shows in `builds health` as work left behind.
- builds removes side worktrees that are free, and adds one when none is. A
  worktree is not free while an agent that builds started still runs in it, even
  after the agent landed and builds released the worktree's claim, so two agents
  never work in one folder at once. The worktree becomes free when that agent's
  process ends.
- `builds item stop` and `builds item drop` end each agent that builds started
  and that works in a worktree the item runs in, before they release the
  worktree, unless another open item also runs or is kept there. A drop, which
  `builds item drop` makes and so does the answer, settle or done of a question
  that drops items, ends the agents only after the drop's record commits, so a
  refused drop ends no agent. `builds agent resume` with no `--item` starts the
  agent in the worktree of its item that runs, and an agent with no such item
  keeps its folder. Claude Code resumes a session from any folder. When the
  folder no longer exists, because builds removed the worktree once its items
  landed, `builds agent resume` refuses and names the folder: the caller resumes
  the agent with an item that runs in a worktree, or starts a new agent. Resume
  also refuses to start an agent in a folder where another running agent works,
  and refuses a message for a running session whose item runs in another folder,
  naming the agent and both folders, because a running session cannot move: the
  caller stops the agent and resumes it.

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
  rest. `builds health` lists an agent that runs another model.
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
  review and `builds health`, and the new judge replaces the old one when it
  runs `builds judge listen`.

## Builds

- Every cargo command runs through `builds cargo`. Tests, lints and checks run
  on the host where they finish first, which may be another Mac or a Linux host,
  with the same output and exit status as on this Mac. Under the live rule
  (below), a run goes to m1 whenever m1 has the cores the run starts with and
  the memory it books, whichever host is warm, and to this Mac when m1 has not,
  except the person's own run, which starts where it can start at once. Under a
  rule without `cargo-m1`, a run that has no warm host goes to the host with the
  most unreserved cores, and to another host before this Mac when they have the
  same, so that both Macs take work at once. While a job that opens windows
  waits for the only host that can show windows, builds sends a new run to that
  host only when no other host has room for the run, even when that host is
  warm. A run that has started stays where it is. A command that needs this Mac
  stays here.
- A crate compiled through `builds cargo` writes the same bytes in every
  checkout: builds' compiler wrapper has rustc write the folder it compiles in
  as `.`, and a build script's output folder as `/OUT_DIR`. sccache strips that
  folder, the cargo home and the home folder, before it hashes a compile, so a
  crate one checkout compiled is a cache hit in every other checkout on the
  host, and in the shared compile cache on the other Mac, whose home folder has
  another name. A crate that compiles in its own folder's path as text
  (`env!("CARGO_MANIFEST_DIR")`) is the exception: it holds its checkout's path,
  so sccache hashes that path and the crate comes only from its own checkout's
  compiles.
- Two checkouts that compile one crate at once compile it once. Before the
  compiler wrapper runs sccache, it takes an exclusive file lock named for the
  compile's key (`caches/compile-locks` on the build volume): the SHA-256 of the
  command's words with the compile folder replaced by `.`, the bytes of each
  `--extern` file, and the bytes of each file of the crate's source folder
  outside folders named `target*`. The second checkout waits, then runs sccache
  and gets the cache hit. A compile that sccache does not cache (crate types
  bin, dylib, cdylib and proc-macro, and incremental compiles) takes no lock,
  and a lock that cannot be taken never fails the compile. The prune deletes
  lock files that no compile took for a day.
- Files that `builds cargo` has rustc write share disk blocks with every file of
  the same bytes that it wrote before on the host. builds' compiler wrapper runs
  sccache, and after a successful compile it hashes each output file of the
  compile that is at least 64 KiB. When the content store (`caches/clones` on
  the build volume) has a file with that hash, the wrapper replaces the output
  with a clone of the stored file that keeps the output's own modification time,
  so cargo still finds it fresh. Otherwise it clones the output into the store.
  It does this only on macOS and only when the output and the store are on one
  volume. A step that fails leaves the output as the compiler wrote it and
  prints one line why. The prune keeps the store under 16 GiB and deletes the
  stored files least recently used first, which stops future sharing and frees
  no blocks a clone still uses.
- Only `cargo test`, `clippy`, `check` and `doc`, `cargo nextest run` and
  `list`, and `cargo mutants` may go to a host: every other subcommand, such as
  `build`, `run`, `bench`, `rustc` or `install`, stays on this Mac. Such a run's
  arguments keep it on this Mac only when they name something a host lacks. A
  path inside the checkout, relative or absolute, goes, and the host reads the
  same file in its copy of the worktree. `--release` goes. `--target T` goes
  when the toolchain file of the run's folder lists T, since builds installs
  those targets on the host, and stays when the caller's environment sets a C
  tool, linker, runner or flags for T, which builds does not pass to a host. A
  path outside the checkout, `--message-format` and `BUILDS_CARGO_HOST=local`
  keep the run here. A measurement that compares its numbers with this Mac's
  sets `BUILDS_CARGO_HOST=local`.
- `builds cargo` prints cargo's JSON messages on stdout when the caller names a
  JSON message format (`--message-format=json…`, or
  `--cargo-message-format=json…` for nextest), as cargo itself does, and builds
  reads the same messages to record the build copies cargo used. builds refuses
  a message format that is no JSON (`human`, `short`), because cargo then
  reports none of the build copies it used.
- Build scripts, compilers and test programs get the variables that give them
  the run's cores and mark their processes. builds passes cargo none of the
  variables that only tell builds how to run the command.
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
  `builds health` reports a refused session as an ssh finding of its own, not as
  part of its busy-process line.
- builds installs the Rust toolchain a checkout pins before cargo runs on any
  host.
- Each step of an app build books the cores that 4 of every 5 of the last 20
  measured runs of its work kept busy at most: a run's CPU time over its time,
  counting the step's app under test and its simulator device. Each cargo run
  books the same of the last 20 measured runs of its repo's cargo runs of its
  kind (its `cores cargo <subcommand>` line): each run's CPU time on the host
  that ran it, counting cargo, each rustc that cargo or sccache's server started
  for it, and the test programs, over the time cargo ran there. A step whose
  work has no measured run, a cargo run whose kind has none or whose caller
  passes `--cores N`, and each `builds remote run` job book 1, 2 or 4 cores (the
  person's own job, below, books other numbers). A `builds run` job books the
  cores below. The repo's `.app-build` lists the number for each kind of job
  (`cores` lines), or the agent passes `--cores N` for a job the repo does not
  list; builds refuses a job with neither and books no default. A job's tools
  run with the cores it got, whatever gave its booking: cargo's jobs, whose
  jobserver also limits the code generation threads of each rustc that cargo or
  the job's sccache client starts, the test threads, and `BUILDS_CORES` for a
  step's commands. builds sets no limit on the job's other threads: the code
  generation threads of each rustc that sccache's server runs for it, an app
  under test and a simulator device. A measured booking counts what those
  threads kept busy; a booking from a line or a flag does not. The person allows
  crowding to make jobs' CPU work take at most 15% longer than it would on a
  host of their own, which `builds replay` measures for each host (below). A
  cargo run that a step started runs inside the step's booking, and fails when
  it finds that booking without `BUILDS_CORES`. Each program that a cargo run
  starts before cargo, such as the build of a repo's tool that the host lacks,
  runs inside the run's booking and gets `BUILDS_CORES`, so a cargo run that the
  program starts books nothing more. A build of a repo's tool that `builds tool`
  or `builds setup` starts reserves the cores that a `builds cargo build` in the
  checkout that declares the tool would book, and gives them to the build's
  program in the same way, so a cargo run that the program starts in any folder,
  such as fetched sources outside every checkout, books nothing more. A run
  inherits only from the reservation of a job that started it, never from the
  hold a process takes for its own upkeep: a build the person starts from the
  dashboard reserves its own cores while the dashboard holds its stop of unused
  simulator devices. The person's own build (`builds build-app`, which the
  dashboard's Build item runs) of each app runs as the step of `.app-build`
  whose command is the build's: it reserves that step's cores and memory as the
  person's own job (it starts at once, as a `--person` run does) and passes the
  cores to its command in `BUILDS_CORES`, so its compiles run within them;
  builds refuses a build that no step names. A cargo run books its cores only
  once it can compile: it first takes a lock on its checkout's build folder,
  which it keeps until cargo reports it has compiled, so a run that waits for
  another run's compile in the same folder books no cores while it waits.
  `builds host list` shows each booking's number and the line, flag or measured
  runs that gave it. A job starts once its host has the memory it books unbooked
  and enough of its cores free. A job whose tools take a core count, a cargo run
  or a step that runs xcodebuild or Gradle, needs 2 free cores, or all the cores
  it books when it books fewer, and takes the free cores up to its booking. A
  step in the simulator needs all the cores it books free, or all the cores of a
  host that has fewer. No host keeps a job waiting that its free cores and
  unbooked memory cover, even when a job ahead of it in line waits for that
  host, unless that job has room there too: jobs that fit start in line order. A
  job ahead that waits for a thing another job holds there, such as the windows,
  keeps the later job off only when the later job uses that thing too, so the
  jobs that want the windows take them in the order they began to wait.
- For each cargo run and each step of an app build that books its own cores,
  builds records when the job asked for its cores and when it got them, the
  cores its tools ran with, the CPU time its processes used in each interval of
  about 5 seconds of its run, which shows its peaks, and how long it waited for
  each of its hosts for each reason, before it got its cores and while its
  processes took back cores it gave back (below). Each time a waiting job looks
  at the hosts, builds takes for each host the first reason of these that keeps
  the job off it: builds is paused; the host lacks the cores the job starts
  with; it lacks the memory; a job there holds the windows the job needs; a stop
  of unused Gradle daemons holds their lock; a stop of unused devices holds a
  booted device; the host has room for the job, but a job ahead of it in line
  waits for the host; or a process outside builds' records holds a lock the job
  needs. The time until the next look counts for that reason. `builds replay`
  reads these records. For each such cargo run, builds also records the most
  physical memory (footprint) that its processes on the host that ran it had at
  once, cargo, rustc and the test programs included; no replay and no booking
  reads it.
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
- `builds run [--cores N] [--memory SIZE] [--host <name>] [--name NAME] -- <command>...`
  runs any command that is not a cargo run or an app build as a job in the
  ledger, so that no heavy work runs outside admission. Agents run through it
  each command they expect to use more than one core or more than 1 GB of memory
  for more than a minute (`builds help workflow`, WHAT AN IMPLEMENTING AGENT
  DOES, step 5).
  - The job books cores and memory like every job: it waits in line until a host
    has room, and its booking ends when the command ends or a stop signal
    reaches builds, which passes the signal to the command's process group. The
    command runs under `nice` as every job of an agent does, with the job's
    variables, and its output and exit status pass through.
  - With no `--host`, or `--host local`, the command runs under
    `builds token --count N --`, N being `--cores` (1 without it), so it holds
    that many core tokens while it runs.
  - `--cores N` books 1, 2 or 4 cores and `--memory SIZE` books that much memory
    (`512M`, `2G`). A figure the flags do not give is the figure of the job's
    name: the cores that 4 of every 5 of the last 20 measured runs of that name
    kept busy at most, and the most memory any of them had. The name is
    `--name`, else the command's program name. A job that lacks a figure from
    both is refused before it books anything, and the refusal names the flag to
    pass: builds books no default for it, and `.app-build` lists no `cores` line
    for it.
  - With no `--host`, or `--host local`, the command runs on this Mac in the
    folder it was given. A command that exits with status 0 records its CPU time
    over its time and the most memory its processes had at once, under its name,
    in the store of the project its folder's repo is in; a command that fails or
    is stopped records nothing, and a folder in no project's repo records
    nothing. With `--host <name>` for another host, builds books the job there
    and runs the command as `builds remote run --working` runs it, in that
    host's copy of the repo whose top folder is the current folder, on a commit
    of that folder's files, and records nothing. builds never places a
    `builds run` job on another host unless `--host` names it, since it cannot
    tell which files and programs the command needs there.
- `builds token [--count N] -- <command>...` runs a command while it holds N
  core tokens (1 without `--count`). A job's tokens are the bytes of the named
  pipe whose path is in `BUILDS_TOKENS`: `builds token` reads N bytes, waiting
  while the pipe holds fewer, runs the command with the same standard streams
  and environment, and writes the same bytes back when the command ends by an
  exit or a signal. It exits with the command's code, or 128 plus the signal
  that ended the command. A SIGINT, SIGTERM or SIGHUP that reaches it goes to
  the command first; one that arrives while it waits returns the tokens it took,
  runs nothing and exits with 128 plus the signal. With `BUILDS_TOKENS` unset or
  empty it takes no token and runs the command in its own place. It is the one
  way wrappers, scripts and helper programs take tokens, and it starts before
  anything else of builds does.
  - On a Mac, `builds cargo test`, `bench` and `run` and
    `builds cargo nextest run` and `list` pass cargo the `--config` argument
    `target.'cfg(all())'.runner=["<builds>", "token", "--"]`, so each test
    process, benchmark and program cargo runs from the code it built holds one
    token while it runs. Build scripts and procedural macros run as part of a
    compile and do not go through the runner. cargo refuses a second runner for
    the target, so builds sets this runner on macOS only, leaving bae's Linux
    runner alone.
  - The comparison program that builds starts to compare a cached run's pictures
    again (`builds shots recheck`, which `builds shots check-program` and the
    cache lookups start) runs under `builds token --` and holds one token.
- `builds install` writes an init script to `~/.gradle/init.d`, which every
  Gradle run reads. When `BUILDS_TOKENS` is set, each task takes one token when
  its own work starts and returns it when Gradle reports the task finished,
  whether the task succeeded, failed or was skipped. A task that has no action
  of its own, such as `assembleFullDebug` or `preBuild`, takes none, and neither
  does a task that is up to date or comes from the cache, since none of them
  runs an action. With `BUILDS_TOKENS` unset or empty the script does nothing.
  The Android Gradle plugin has no setting for D8's thread count, so builds sets
  none.
- Each build host runs one token pool, which hands the host's cores out to jobs
  as tokens, one token for each core. `builds install` starts it on this Mac and
  `builds host setup` on each other host, as a launchd job (a systemd unit on
  Linux) that starts the pool at login and again whenever it exits; an install
  starts the pool again only when the pool's code changed, and the jobs that
  were joined join the new pool at their old places in line. A job joins the
  pool of the host its commands run on with a named pipe of its own in the
  pool's folder (`.token-pool/jobs` on the build volume), over the pool's
  socket, and stays joined while its builds process runs: when that process
  ends, however it ends, the pool counts every token it handed the job as free
  again. A job on another host joins there through `builds token-pool join`,
  which runs the job's command with the pipe and exits with its status.
  - The pool cannot see a process that waits for a token, and a job's processes
    give tokens back into the job's own pipe. So the pool puts at most one spare
    token in each pipe and looks at every pipe 50 times a second. A job whose
    process took its spare gets the next free token at once. A spare that no
    process takes within 100 ms goes back to the pool, and the job waits twice
    as long for its next spare each time, up to 1.6 s.
  - Free tokens go to the jobs in the order they started, the oldest first; a
    step of an app build stands where its build started. While the oldest job
    that waits for a token has none and no token is free, the pool takes back
    the tokens that the processes of younger jobs give back and gives them to
    the oldest job; a younger job's process that waits for a token races the
    pool for each one.
  - The pool hands out no token while macOS's memory pressure level
    (`kern.memorystatus_vm_pressure_level`) is not normal (1), and takes back
    each token that a process gives back meanwhile; a process that holds a token
    keeps it until it ends. On Linux the pool reads the level from the memory
    available, as the host probe does. A pool that cannot read the level hands
    out no token and logs why.
  - The pool logs to `~/Library/Logs/builds-token-pool.log`
    (`~/.cache/builds-token-pool.log` on Linux), which it starts again past 16
    MiB, keeping the last one beside it: a line for each job that joins and each
    that ends, with the tokens the pool gave it, the most it held at once and
    how long it waited for a token; a line each time the memory pressure leaves
    normal, with the tokens the pool handed out in the 10 seconds before, by
    job; and a line each minute that a job was joined, with the tokens jobs held
    on average and how long hungry jobs waited.
- Live builds runs under one rule, named by the first line of the file
  `live-rule` beside the lists' folder, or by the default name when the file
  does not exist:
  `apps-local+cargo-m1+devices-2+device-wait-63s+device-idle-630s+never-shut+idle-2048m+checkouts-mac-2+checkouts-ios-2+checkouts-android-2+mem-50+job-max-4g`.
  The replay (below) takes the same words, so a rule that a replay ranks first
  goes live by changing that one line. Each operation, such as taking an app
  checkout, booking a step or a simulator round, reads the file when its ask
  starts, and a job keeps the rule its ask read while it waits; an edit applies
  to the next ask. A word sets one setting: where app builds run (`apps-local`,
  `apps-anywhere`) and where a cargo run prefers (`cargo-m1`, `cargo-anywhere`);
  the most simulator devices a host keeps booted (`devices-N`), how long the
  device line waits in total before a second boots (`device-wait-<N>s`), and how
  long a second device idles before it shuts down (`device-idle-<N>s`); whether
  an idle device shuts down for a waiting job's memory (`never-shut`,
  `shut-for-memory`); what a booted device that no job runs in books
  (`idle-<N>m`, in MiB, or `idle-measured`); how many app checkouts a lane of a
  platform has (`checkouts-<platform>-N`); what share of the memory a job, a
  running device or the Gradle daemons use each books (`mem-<N>`, in percent,
  where the live rule's `mem-50` books half); the most one job books after that
  share (`job-max-<N>g`, in GiB, or `job-max-none`), which the devices and the
  Gradle daemons, booked once for every job on a host, never take; and the
  booking and line settings the replay's other words name. A file that names no
  rule fails every job that reads it, naming the file. `before-2026-12-08` names
  the rule builds ran under before 2026-12-08. The person decided the live
  rule's settings that day, and that exact accounting of an idle device's memory
  is not the point: an idle device books 2 GB, a size the person set that the
  `mem-` share leaves as it is, and memory must never get badly overcommitted,
  so no job starts on a host whose memory pressure is not normal, until it is
  normal again, except the person's own job and a job that takes back its own
  cores.
- `builds replay` runs the jobs that every project's store recorded over a span
  of local time through builds' own admission code, on simulated hosts, under
  the live rule or each other rule that it names, all on one reading of the
  hosts, and prints for each host the share of its cores in use while work
  waited for it, the time its jobs waited, the time jobs waited for it by
  reason, how much longer crowding made their CPU work take, the longest wait of
  a job it ran, how many idle simulator devices the line shut down there for a
  waiting job's memory (only a rule with `shut-for-memory` shuts any), and when
  its last job ended, each beside what the record shows where the record has it.
  The simulated hosts have each host's cores, its memory as builds reads it now,
  and the work outside builds that each host's CPU samples show. Each job asks
  for its cores when its record says. The next step of an app build, and the
  next cargo run in an agent's worktree, ask the recorded gap after the job
  before them ended, and the first step of an app build asks it after the last
  step of the build before it in its app checkout, which takes one build at a
  time. A job uses the CPU time its record shows, and a job whose tools take a
  core count, such as cargo or xcodebuild, keeps no more cores busy than its
  tools get. Every other rule makes one or more of these changes to the live
  rule: each job books another percentile of its measured runs, from the median
  to 9 of every 10; a job keeps off a host that a job ahead of it waits for,
  unless that job waits there only for a thing the later job does not use and
  keeps its room with the later job running; every job waits for all the cores
  it books; a job goes to the host with the largest share of its cores free; a
  job goes to the host where, after it books, the largest share of the host's
  bookable memory is left (`memfit`), where the first step of an app build
  counts the largest booking of any of its steps, less its steps in a simulator
  device on a host that keeps none, which run on this Mac, and the build's later
  steps run on the host its first step took, and `memfit-builds` does that for
  app builds alone, so each needs `apps-anywhere`; every app build runs on the
  host it ran on in the record (`apps-anywhere`) or on this Mac alone
  (`apps-local`); a cargo run goes where its checkout's last run was or where
  the most cores are free (`cargo-anywhere`), or to a host other than this Mac
  whenever one has the cores it starts with and the memory it books, whichever
  host is warm, and to this Mac only when none has, except the person's own run,
  which goes where it starts at once (`cargo-m1`); a rule joins with another by
  +, but `apps-local` does not join with `memfit` or `memfit-builds`; a running
  job's reservation follows the cores its processes keep busy, interval by
  interval. The replay ends with a table of each rule's waits, the longest wait
  of one job, each host's longest wait, the idle simulator devices the line shut
  down there for a waiting job's memory, its CPU use while work waited for it,
  slowdown and last end. A replay changes no rule that builds runs. A replay
  reads copies of the stores, which it moves to its own schema and deletes when
  it ends, and takes no use of the install, so it writes none of the install's
  files, and a builds of another schema or state format replays the live record.
- A step of an app build that starts while its host would leave cores idle books
  more than its booking: the host's free cores that no waiting job and no build
  that waits for an app checkout there will need, counting for each such build
  the cores its first step books, up to the most cores a measured run of its
  work kept busy. A step with no record books only its number. The step's tools
  run with these extra cores too, since cargo, xcodebuild and Gradle fix their
  parallelism when they start, and a job that comes later waits for its cores as
  any job does: a running step gives cores back only while it waits for another
  builds job (below).
- A step of an app build and a `builds cargo` run that books its own cores
  install the checkout's toolchain, run its prepare programs and put its tools
  in place before they book, so they hold no cores while they wait for the locks
  of that work, and the `builds cargo` runs inside a step do none of it again.
  `builds app-build` does it once for a checkout, before the first step it
  admits that its store of kept outputs does not already serve.
- A job that has booked cores gives them back while one of its processes on this
  Mac waits for a lock that another builds job holds, as when a `builds cargo`
  run inside a `builds run` job reaches such a lock: the lock of a Rust
  toolchain that a job holds while it runs a checkout's prepare programs or
  builds a repo's tool, the lock of a toolchain's install, the lock of a repo's
  tool that another job copies or builds, or the cleanup of the build volume.
  builds then counts none of the job's cores as reserved, so other jobs start on
  them, and the process says so. Once it has the lock, the process takes the
  cores back before it goes on: at once when they are free or another process of
  the job took them back first, and else in line, for all of them, ahead of each
  job that asked for cores after the job started. It takes them through a pause,
  since the job runs already. The job keeps its memory and its things meanwhile.
  When the process ends before it takes them back, the job's other processes
  hold the cores again. A job's process on another host keeps its cores while it
  waits, since only this Mac keeps the record.
- builds keeps one record for each host of its cores, its memory, each of its
  simulator devices by name, its Gradle daemons and its windows, and of who
  holds each. A job asks the record once for everything it needs (its cores, its
  memory, and a simulator device, the Gradle daemons or the windows when it uses
  them), gets all of them at once on one host or waits holding none, and holds
  them until its last process exits, but for its cores while it waits for
  another builds job (above). A simulator or shots step uses one device,
  whatever the number of its scenes: it takes a booted device that no job holds
  first, then another device builds knows, then a new one. The memory devices
  book, not a count, limits how many run on a host, and runs of different builds
  use the host's devices at the same time. A device that a step runs in books
  the most a device used while a step ran, from the step's measured runs. A
  booted device that no job runs in books what the rule says: 2 GB under the
  live rule, whatever its `mem-` share, or what its processes use now under
  `idle-measured`. When a step that ran in a device ends, builds ends the apps
  that run in the device (`simctl terminate` of each) and uninstalls each app
  that is not Apple's (`simctl uninstall` of each bundle id of `simctl listapps`
  that is not `com.apple.*` and has `ApplicationType = User`), so an idle device
  holds only the simulator's own processes and apps, and no data container of a
  test app. A step that ran to its end fails, naming the device, when either
  fails. A host's memory pressure that is not normal keeps every job but the
  person's and one that takes back its own cores off the host until it is
  normal.
- A host's record says whether it keeps simulator devices
  (`builds host simulators <name> keep|none`); this Mac always keeps them. A
  step in the simulator of an app checkout on a host that keeps none runs on
  this Mac, in a copy of the checkout at the same commit: builds copies there
  the folders that the repo's `.app-build` names in its `built` lines, sending
  only the files that changed, and brings the step's results back as from a step
  on the host. The checkout's build steps still run on its host, and the builds
  daemon shuts down each device on that host that no job holds.
- `builds pause --why TEXT` holds every new job and `builds resume` ends the
  hold. While builds is paused, each cargo run, app build step and other job
  that asks for cores, except the person's own job (below), waits on its host
  before it reserves them, and says each minute that builds is paused, by whom,
  since when and why; none fails or times out. A job that runs already finishes.
  `builds agent run` and `builds agent resume` refuse while builds is paused,
  naming the pause. `builds host list`, `builds health` and the dashboard show
  the pause on their first line, and health prints no line for items that wait
  for an agent.
- The person's own job goes first in the waiting line and waits for room as any
  job does: builds never stops or pauses a running job, for the person's job or
  any other. `builds app-build ... --person` and `builds cargo --person ...`
  mark one command as the person's, for each step it runs, until it ends; the
  dashboard's shots runs pass it too. The job books what its kind books (above),
  or with `--cores N` any number up to its host's cores. A person's job runs
  while builds is paused, since the pause holds the agents' work and never the
  person's live build.
- Each job books memory, and a host admits a job only when its memory not yet
  booked covers the job's booking. A step of an app build books the most its own
  processes used in the last 20 measured runs of steps that did its work, less
  its simulator device and the Gradle daemons, and a job with no record, such as
  a cargo run, books a size measured by hand. A `builds run` job books the
  memory below, never a size measured by hand. A device a job runs in books the
  most a device used on that host while a step ran, and the Gradle and Kotlin
  daemons book the most they used together, once while one of them runs or a job
  uses them. Under `idle-measured`, a device no job runs in books what its
  processes use at the moment builds looks for room, not its peak or what it
  used before a step began: builds counts that memory in what its own processes
  use and takes the rest of the memory in use from what it can book, so the
  device takes from that only what macOS counts it using, its compressed memory
  at the size macOS compressed it to. The memory builds can book on a host is
  its memory less what macOS and the person's own apps use at the moment builds
  looks for room. A host where no job holds cores, and the person's own job,
  start whatever the memory, but no job starts on a host whose memory pressure
  is not normal, except the person's own job and a job that takes back its own
  cores. `builds host list` shows each host's booked and bookable memory, each
  holder's cores, memory and things, each device no job runs in with what it
  books, each device that is shut down, and the host's memory pressure when it
  is not normal.
- Every job that builds runs for an agent (a cargo run, an app build step and
  the processes of the simulator devices it uses) runs 5 nice values below the
  process that started it, on this Mac and on a host, so the control processes
  (the agents' sessions, `builds health`, the dashboard daemon and ssh) keep
  their share of the CPU when a host is oversubscribed, whatever nice value they
  run at themselves. When builds boots a simulator device it lowers the device's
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
  a step leases a booted device before any other. Each round, the builds daemon
  keeps the Gradle and Kotlin daemons up while an app build that runs or waits
  in a lane's queue will use them, on the host of the checkout it holds or,
  while it waits, on each host of a checkout it may take, and stops them once no
  build will use them and no step holds or waits for them, with no idle timer.
- Each host that keeps simulator devices keeps one of builds' devices booted:
  the daemon boots the lowest numbered one when it finds none booted and no run
  leases one, and it never shuts down the last booted device for being idle. A
  host that keeps none has the daemon shut down each device that no job holds.
  Each host has a device line: the steps that wait for a device there, each with
  how long it has waited. When the waits of the line add up to the rule's
  threshold (`device-wait-<N>s`, 63 seconds under the live rule) and fewer
  devices than the rule's maximum (`devices-N`, 2 under the live rule) are
  booted or leased, the next step that leases a shut down device boots it, and
  until then a step waits for a booted device. The line's total grows with each
  step that waits, so several waiting steps boot a second device sooner than one
  does, and a line with no step counts zero. The threshold is what a boot costs
  the host: on this Mac a device took 20.5 seconds to become ready and burned
  593 CPU-seconds in its first 2 minutes across 14 cores, 20.5 + 593 / 14, or 63
  seconds, which the waiting steps must lose in total before a boot pays. The
  daemon shuts down a device past the first that no run has leased for the
  rule's idle time (`device-idle-<N>s`, 630 seconds under the live rule, 10
  times the threshold), writing why to the simulator log, and shuts down no
  device when it is the last one booted. No job's need for memory shuts a device
  down under the live rule (`never-shut`). Under a rule with `shut-for-memory`,
  a device on this Mac shuts down only for a job that waits for memory. When a
  waiting job has the cores it needs on this Mac and its things are free, but
  not the memory, and it would fit if the booted devices that no job runs in
  were shut down, builds first lets each waiting simulator step that can start
  on such a device start there, ahead of the job in line. Only when none can
  does builds shut down, for the job, the device that no run has used for
  longest, writing why to the simulator log, and the job then looks again.
  builds shuts down no device for a job that would not fit even if those devices
  freed what the rule books for each: all the memory their processes use, or the
  fixed share of a rule that books one. A device that shuts down frees only what
  macOS counts it using, its compressed memory at its compressed size, so a job
  may still lack room after one shuts down, and then the next one shuts down.
  When the daemon cannot shut one down, the dashboard's top bar names the host
  and shows the error until a later round succeeds. When it cannot read the
  hosts or the lanes' builds, it shuts nothing down, and the top bar shows that
  error for every host until a later round reads them.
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

## App builds and shots

- An app build builds a branch where it is needed: builds picks the steps, lanes
  (mac, ios, android) and hosts from what the branch changes, and runs only the
  test classes and the shots of the screens the caller names, plus the classes
  the repo's `.app-build` requires for the paths the branch changes. CI runs the
  full suites.
- builds refuses an app build that names every shot of a lane, except as an
  explicit full run, and a step that only CI runs.
- A step that `.app-build` declares stored (`stored <step> inputs`, `outputs`,
  `env`, `deps`) runs once per key on each host. Its key hashes the step's
  command, the git blobs of every file its input pathspecs match at HEAD, the
  declared variables' values and its program's bytes. When the host's store
  (`caches/steps` on the build volume) holds the key, builds puts the kept
  outputs in the checkout, writing only files whose bytes differ and deleting
  files that an output folder or an output pattern's matches hold and the kept
  ones lack, and the step runs nothing. `builds app-build` looks in the store
  before it admits the step on this Mac, so a step whose outputs the store holds
  books no cores or memory and waits for no turn. Otherwise the step runs, and
  when it succeeds builds keeps its outputs under the key, as clones where the
  file system makes them. A step whose inputs differ from HEAD runs and builds
  keeps nothing, since its key would not describe what it read. A step that read
  a file of the checkout that git does not ignore and that no input covers, as
  its declared dependency files say, fails, so a key never leaves out a file the
  outputs depend on. The prune holds the store under 16 GB on each host,
  deleting the least recently used keys first.
- Under the live rule (`apps-local`), every app build runs only on this Mac, in
  an app checkout that builds hands to no agent. builds adds app checkouts while
  builds wait on this Mac alone, on the terms below for this Mac (disk room
  above the removal target, and the cleanup when the disk lacks it), and gives
  no build a checkout on another host: a build never takes one, and
  `builds prune` removes each checkout on a host other than this Mac, whatever
  the host's disk holds and whenever a build last used it, except a lane's last
  and one a build holds, which the next prune removes. A lane has at most the
  checkouts its rule counts for its platform (`checkouts-mac-N`,
  `checkouts-ios-N`, `checkouts-android-N`), the agents' own included, and under
  a rule that runs every app build on this Mac only the checkouts on this Mac
  count, since no build takes another. The live rule counts 2 for each lane; the
  person raised android from 1 to 2 on 2026-12-08, once this Mac's build volume
  had about 109 GiB free. The first counts came from this Mac's disk: on
  2026-12-08 its build volume had 40 GiB free against the removal target of 50
  GiB (floor 30 plus margin 20), with its 6 checkouts of bae taking 165.0 GiB
  (android 28.4, ios 22.3 and 21.6, mac 29.4, 32.0 and 31.3). Counting each lane
  at its largest checkout, 2 mac checkouts take 64.0 GiB, 2 ios take 44.6 and 1
  android takes 28.4, 137.0 GiB in all, which leaves 40 + 165.0 - 137.0 = 68.0
  GiB free, 18.0 GiB above the target. A mac checkout has grown to 42 GiB; if
  both did, the 2 take 84 GiB, 157.0 GiB in all, and 48.0 GiB stay free, 2.0 GiB
  under the target, where the prune would remove a checkout that no build used
  in the last 24 hours and never a lane's last. A rule that counts more
  checkouts, such as one more for the mac lane (about 32 GiB), takes the volume
  under the target at once, so the disk decides the counts the search may try.
  The rest of the paragraph below states what a rule without `apps-local` does,
  and the terms for this Mac's disk that both share.
- App builds run in app checkouts that builds hands to no agent. Under a rule
  without `apps-local`, builds adds app checkouts while builds wait, on the
  build host with the most room: of the hosts with unreserved cores for the
  lane's build step and disk room for the checkout (below), the one with the
  most unreserved cores, and of those with as many, the one with the most free
  disk left above the removal target. This Mac takes a checkout only when no
  host can. No count of the checkouts a host keeps stops it from taking one,
  since a checkout that no build uses takes only disk. A build that joins a
  lane's queue and must wait looks for room at once, and looks again whenever a
  build's cores free up or a cleanup ends, so a lane adds a checkout when that
  room appears while builds wait, not only when a build joins. Only the look at
  joining runs the cleanup for this Mac's disk. builds adds a checkout on a host
  only when the host's free disk, less the size the new checkout grows to and
  less the size of each checkout that builds added there and in which no build's
  build steps have finished yet, stays at or above the removal target, the floor
  plus its 20 GiB margin. A checkout's size is the most that a grown checkout of
  its lane on this Mac took when builds last measured it. builds records a
  checkout it adds and the checkout's booking in one write, so a failed add
  leaves neither and no checkout that builds added goes unbooked. Several adds
  in the same minute count each other's checkouts, and each checkout's record
  says what free disk it saw, what the checkouts that had not grown yet booked
  of it, and what the add left above the target. builds removes a checkout only
  when its host's free disk is under that same target, or this Mac's disk lacks
  a new checkout's room, the one no build used for longest first and none that a
  build used in the last 24 hours, keeping each lane's last, so builds never
  removes a checkout at the next reading of the disk after it added it. When no
  host can take a checkout and this Mac has the cores but not the disk for one,
  the build runs the cleanup until this Mac has the checkout's room, waits for
  it, and adds the checkout here. A build in a lane with no checkout adds one.
  Both Macs take builds at once, and neither waits for the other to fill: a
  build runs on the Mac with the most room where its first step starts (the
  cores the step books free, and unbooked memory for the step and the things it
  uses), and when another Mac, such as m1, has as many free cores as this Mac,
  on that Mac. Each agent keeps one app checkout per lane on each Mac it builds
  on, so each Mac keeps its build output, its later builds there are
  incremental, and they wait in no queue. On the Mac with the most room, the
  build runs in the agent's free checkout, or when the agent has no checkout
  there, in a free checkout that no waiting build needs, which the agent keeps
  beside its others; when that Mac has neither, the build tries the Mac with the
  next most room. When no Mac with room has one, the build waits in the agent's
  checkout on a Mac with room for its other build there, and when no Mac has
  room, in the agent's checkout on the Mac with the most room. A new app
  checkout starts at once from a clone of the lane's warmest checkout on its
  host that no build uses, or cold when every one is building.
- Nobody edits in an app checkout. A build of a dirty app checkout fails, and so
  does a build whose steps change a file of the commit it builds. git never
  counts a link that builds makes to a build folder or a tool as a change, at
  any commit, so a build folder that main adds fails no build of an older
  branch.
- builds records, for each step of an app build, the host it ran on, its wall
  time, and the CPU time and the most physical memory (footprint) of every
  process the step starts, which it reads each second: the step's own processes,
  the app under test and its test runner, the simulator device the step runs in
  and the Gradle daemons it uses. For the device and for the Gradle daemons,
  builds also records the memory they used when the step began and the most they
  used while it ran. The app build prints these figures after each step, and
  `builds item times` shows them beside each step. builds also records the work
  each step did, so that it can compare the runs of steps that do the same work:
  a step of `.app-build`, the runs of one test line, or for a lane's shots line
  its capture step, a run that checks the capture's shots, or a run that takes
  and checks its own.
- A test or step that runs past the time the repo's `.app-build` gives it fails
  the build. A wait of 3 seconds or more inside a test shows as a stall, even
  when the test passes.
- An XCTest test that has begun and has not ended 30 seconds after its
  `.app-build` time stops the step while the step still prints (the output of
  Swift Testing, nextest and JUnit runs shows no test beginning, so only the
  quiet limit stops a hung test of those): builds samples the step's processes,
  kills the step's process group, names the test, and fails the build, so a test
  that waits on something that never comes does not hold the lane until the
  step's quiet limit. A step that prints nothing for its limit is stopped the
  same way, with the sample.
- A Mac shots scene that waits on something that never comes fails within 90
  seconds, and its failure names the scene and what it waited for, and the run
  goes on to the next scene.
- A build may run tests that open windows on this Mac, where they show on the
  person's screen (decision #485 of project builds).
- A build never runs a step that opens windows or drives the UI (XCTest UI
  tests, shots shown in a window) on a host whose Automation Mode asks for a
  password, because macOS then shows a password prompt on that Mac's screen and
  the step waits for it. Such a build takes a host that needs no password, and
  when none does, it takes one and holds its window steps there. `builds health`
  names each host to set up with `builds host setup`. A build that draws or
  drives the UI takes the same way a host whose screen is not locked and that no
  system alert or loginwindow dialog covers, and whose lid is open or that has
  another display, when one can.
- A build that waits for a host to show the windows of a step (its screen is
  locked, a system dialog covers the apps, its lid is closed with no display, or
  Automation Mode asks it for a password) leaves that host when another host can
  show windows and has a free checkout of the lane and room. It frees its
  checkout and runs its steps again in a checkout on the other host, its agent's
  checkout there or a free one of the pool, and a build in the lane's line keeps
  its place there.
- While no other host can run a step that a host cannot (for the reasons above),
  or while Chrome cannot start on the build's host, builds holds the step and
  says why. For a system dialog, builds also notifies the person on this Mac
  every 5 minutes and puts a your-step question first on the stack, which closes
  when the dialog ends.
- When a host lacks a setting that UI tests need (Automation Mode without a
  password, developer mode, or its user in the \_developer group), the reading
  that gives `builds health` its line for the setting also puts a your-step
  question first on the stack of each project, with the effect slows-agents,
  that names the host and the command that turns the setting on. The question
  closes when a later reading shows the setting on. A reading that fails changes
  nothing.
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

## Health and the dashboard

- At a health check, the coordinator keeps work moving: it starts ready work,
  unblocks stopped items and answers agents. `builds health` prints a report
  that reads whole, in this order:
  1. The Macs: one line for each build Mac, printed every time, whatever is far
     from usual: its load against its cores (the 1-minute and the 15-minute load
     average) and the room the 15-minute load leaves (its cores less that load),
     the cores builds has booked there, its memory pressure and free memory, its
     CPU use over the last 15 minutes against the 70% target (measured from the
     CPU in use, not the load average), the simulator steps in that time that
     waited on a boot, its booted simulator devices, and its three busiest
     processes, each with what it belongs to (a build step, an agent's shell, a
     test binary, an app that a step launched from a builds checkout, or "not
     builds"), so a reader sees what the Macs do beside what builds thinks they
     do. One verdict line follows: which Macs have room (2 cores or more left by
     the 15-minute load, and memory under no pressure) and the ready items and
     waiting builds that could fill it, or that no Mac has room.
  2. Far from usual: one line for each measure far from its usual value, with
     the measure beside its usual value. A measure at its usual value prints
     nothing. Items that share a worktree are one line that names the worktree
     and its items. The measures are each item in flight (its age, its
     worktree's time since the last write and the last commit, its commits
     waiting), the findings and disputes that wait for the judge, the questions
     that wait on the person, each app lane's builds waiting and running, each
     host's memory pressure, each host's load for each core, and the rates of
     landings, start to landing, review turnaround and rounds, the share of
     findings confirmed, app builds and their failure rate and queue wait, test
     and hook failures, the share of in-flight time in each card state, and the
     load on each host's cores. For a worktree whose claim note says held,
     `builds health` measures no time since the last write or the last commit,
     because no agent works there on purpose. The item's line quotes the note.
  3. Now: one line for each project: its items in flight, its builds waiting,
     the questions that wait on the person, and the items landed this hour
     against the usual hour.
  4. Since the last check: one line for each project, about what changed since
     the same caller's last run (the last hour for a caller with none): the
     items that landed, how many landings, app builds and test runs failed, and
     each agent that ended without landing.
- Every usual value is the median of the last 14 days of what builds already
  records (the lists' runs and landings, the card states, the commit hook runs,
  the app builds, the reviews, the host samples). A measure is far from its
  usual value by its own norms, never by a cause someone named, and
  `builds health` marks it.
- At each check the coordinator runs the verdict that the person asked for
  (decision #1223): look at each Mac's load average and available memory, and
  decide whether more work can run, then start ready work on a Mac with room in
  the same turn. While an item is ready with no agent or a build waits, a Mac
  with room for 2 cores or more is a needs-action line that names the Mac and
  the items; a Mac with room and no ready work is a needs-action line that says
  the queue is empty and how many items wait in the backlog for the person to
  start. When builds could not read the lists, that Mac's line says so and names
  what it could not read, and says no queue is empty. When builds could not read
  a store, or a host gave no CPU figure, the Macs lines say which figure they
  lack instead of showing none. The person's target for the build Macs (decision
  #1221) is that, while an item is ready or a build waits, each Mac's CPU use
  over the last 15 minutes stays at 70% or more and no simulator step waits on a
  boot; a Mac that misses either is a needs-action line that names the Mac and
  the numbers.
- After those lines, `builds health` lists what else is stuck or needs acting
  on: work that has not moved for 30 minutes (not the design session's items,
  which the coordinator never takes), disk under the floor, junk shells,
  unlanded work in a worktree no one claims, findings that wait for a judge. The
  line about a judge that cannot work says so, with how long it has settled
  nothing and the usual review turnaround. `builds health` lists no cause that
  an outcome measure already shows, and no branch that no worktree or item holds
  (the dashboard's Leftover work list shows it). Before it prints, it makes each
  fix that needs no judgment, such as releasing claims nothing holds, and writes
  what each fix did to its log, never to the report.
- Each junk-shell line in `builds health` names a process that runs when the
  report is made, with its pid, age and command: builds reads the process list
  again for the report and does not copy the shells from the dashboard's earlier
  reading, in which a shell may have ended. `builds health --stop-junk` reads
  the same list in the same way and stops the shells the report names, and no
  other. Idle shells appear in neither.
- `builds health` tells a session to release a worktree only when no item runs
  there.
- `builds health` reads every claim whole. When it cannot read one, it prints
  one line, "health could not read the claims: ...", and no finding that depends
  on the claims. The dashboard's health says the same while its daemon has not
  read a claimed worktree yet.
- The report is short enough to read whole in about 20 lines. A step that many
  items ask for is one line with the count and the names to act on: branches
  reviewed and ready to land (worktree names), branches whose agent must fix
  confirmed findings (worktree and count), findings that wait for the judge,
  items ready with no agent (count and the first three in queue order), and
  items that block others (how many each blocks). A status row (shells,
  dashboard, cleanup, busy processes) prints only when something is wrong.
- A session becomes a project's coordinator with `builds coordinator listen`, in
  place of any earlier one. builds runs `builds health` every 5 minutes and
  sends each coordinator whose session runs the far and needs-action lines that
  are new since its last report, each on one line, after a line that gives the
  time. Two lines end the message: one says `builds health` prints the full
  report, and the last says "Keep work moving; propose an improvement only for
  repeated waste whose cost and cause the records show." When no line is new,
  builds sends nothing. A far line is the same line while only its numbers move,
  a line about a Mac's room, CPU use or boot waits is the same while it says
  that of the same Mac, a busy or wedged process is the same while its host and
  pid stay, and a line that comes back after it went away is new again. When a
  run fails, the dashboard shows why at its top until a later run succeeds.
  While a project has open work for the coordinator outside the backlog and no
  coordinator session runs, the dashboard's Waiting on you says the project has
  no coordinator.
- The coordinator reads a far line to see whether it stops work that should
  move, and unblocks that work. It proposes an improvement only when the records
  show the same waste more than once, how much time it cost, and its cause,
  confirmed in the code or the logs. With any of those missing, it proposes
  nothing, and it never proposes a workaround for a cause it has not found.
- An improvement must not break what works. A change to admission or build
  placement runs through `builds replay` first and goes live only if it beats
  today's rule there. Any other change keeps its area's tests passing.
- When the cause lies in how a whole area works, such as admission, disk or
  build placement, or several findings share an area, the coordinator writes a
  plan in plans/ with its layers, not one-off items. A plan whose change the
  replay or the area's measurements prove better than today's rule goes ahead
  with no approval. A plan that rests on a choice no measurement settles goes to
  the person first, on the stack.
- The dashboard draws none of the far, now and since lines.
  `builds health --json` carries them under `outcomes`, and every finding whole.
- The dashboard, at http://127.0.0.1:7787/, shows the hosts' load and disk, each
  repo's lanes and worktrees, and the lists. A lane card names the title of the
  item, worktree and branch of the build that holds a checkout and says whether
  its step runs or waits, and a list names every job of the core ledger, those
  that wait first, with the same fields, the cores it holds, and for a waiting
  job how long it has waited and what it waits for on each host that can take
  it. A waiting job's record in the core ledger carries, for each of its hosts,
  the reason its latest look found (as for the wait records above), the memory
  it would add there and the memory the host had left to book; the job rewrites
  the record when one of these changes, and leaves it as it is after a look that
  changes none. The dashboard names each host's reason with its figures: "waits
  4m for 2 cores on m1", "waits 4m for 6.0G of memory on m1 (1.3G left to
  book)", and for the other reasons "for the windows", "for the Gradle lock",
  "for a simulator device", "behind a job ahead of it", "for a lock outside
  builds" and "until builds resumes". When the reasons differ by host, it names
  each host's: "waits 4m: m1 for 6.0G of memory (1.3G left to book), local for 2
  cores". A job that has not looked yet reads "waits 0m for its first look at m1
  or local". Its buttons that change state work only from this Mac.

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
- A compile never waits on the shared cache. When the server is stopped or the
  cable is unplugged, sccache compiles and keeps the result in the Mac's own
  disk cache.
- `builds prune` and the cleanup job on the host that serves the cache delete
  each file that no compile read or wrote for 24 hours, then the files that
  compiles read least recently until the cache is under 100 GiB, and say how
  many files they deleted and when a compile last used the newest of them. A
  file's access time says when a compile last read it. `builds status` on that
  host and `builds host cache-server` show the cache's size, its number of files
  and the bytes last used over 1, 6 and 12 hours ago.
- builds reaches a host at the target recorded with `builds host add`; for the
  host that the cable joins, the target holds the cable's address. A Linux host
  takes no part in the shared cache.

## Disk

- builds keeps the build volume above a free-space floor of 30 GiB by deleting
  idle build folders and caches, never the main checkout's builds. Under the
  hard floor of 10 GiB, builds refuses to start a build rather than let it run
  out of space halfway.
- Each build folder of an app checkout stays within the cap its `.build-dirs`
  line gives across every build that runs in it. Once a build has checked out
  the commit it builds, before its first step, builds takes each folder's cap
  from that commit's `.build-dirs`, books the most that one of the last 10
  builds grew each folder, leaving out a build that refilled a folder builds had
  emptied, and when the folder and that growth pass the cap, builds deletes the
  build copies in it that no build used for longest until they fit, or the
  folder whole when those are not enough.
- Once a build has checked out its commit, builds also deletes, in each folder,
  every build copy that none of the checkout's last 10 builds used, whether or
  not the folder is over its cap, and nothing before the checkout has recorded
  10 builds.
- A worktree that is no app checkout has no builds to count, so each kind of
  `builds cargo` run in it keeps its own record of its last 10 runs: a kind is
  cargo's subcommand (`check`, `clippy`, `test`, `doc`, `build`, `bench`, `run`,
  `rustc`, `rustdoc`) or `nextest` with its own subcommand (`nextest run`,
  `nextest list`). `install` and `mutants` runs are no kind. Each run marks the
  units it used with its kind and the time. After each such run, builds deletes,
  in each folder of the worktree's `.build-dirs`, every build copy that each
  kind which used it last used before that kind's oldest recorded run. A kind
  with fewer than 10 runs recorded keeps every copy it used, and a rare kind
  never holds back the deletion of copies other kinds used. A copy that no kind
  marked goes, so a run that could not mark every unit it used counts as a run
  but deletes nothing, and says so. While another `builds cargo` run holds the
  worktree's build guard, builds deletes nothing, says so, and leaves the copies
  to a later run. A run that fails or is stopped counts as a run.
- builds removes no app checkout that a build used in the last 24 hours to reach
  the free-space target, since a removed checkout starts cold. Under the target
  with only such checkouts left to remove, builds warns and goes on.
- Disk is never a question for the person: under the floor, the coordinator
  starts no new work until builds frees room.

## Installing

- A landing in agent-instructions installs builds from the main checkout's
  committed HEAD, on this Mac and every host.
- An install never stops or restarts an app build, running or queued, except a
  lane that a host holds because it cannot show windows (below): each other one
  ends on the builds it started with.
- An install that keeps every store's schema and the format of the stored state
  moves nothing and waits for no builds command.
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
  Its waiter waits until no app build, `builds build-app` or `builds lock` of
  the earlier builds runs or waits in a queue; meanwhile an app build that
  starts runs on the earlier builds, the waiter waits for it too, and every hook
  run, review, landing and other command starts and runs on the earlier builds.
  Once no app build is left, the waiter closes the app builds gate, so that an
  app build that starts waits for the install, then runs the installed builds;
  it waits for the hook runs, reviews and landings that would write the lists
  with the earlier version, and those that start meanwhile wait for the install.
  A later install that moves a store or the state replaces the earlier one, and
  its waiter runs once the earlier waiter ends. When the waiter fails,
  `builds land` says so until an install succeeds.
- A lane that holds a step because its host cannot show windows waits for a
  person, not for its own work, so an install never waits for it: the waiter
  wakes its app build, and the lane ends at once, lets its checkout go and asks
  for the app build again, which runs on the earlier builds and ends again at
  its next hold while the waiter waits, so the app build runs only once the host
  shows windows or the install ends.
- One format stamp covers the state that builds processes write for each other:
  the core ledger, the hosts file, the app lanes' run and lock files, and every
  other file a running builds reads that another builds process writes. Each
  process that reads that state holds a use of the install gate for its whole
  life; an app build holds one for its lanes and its waits in a queue, and a
  builds command that an app build's step runs, such as its `builds cargo`, runs
  under that use and never waits for an install that waits for the app build,
  even when a script cleared its environment. When an install changes the
  format, its waiter also waits for each other use of the state, such as a cargo
  run, once no app build is left. A process that waited for an install runs the
  installed builds in its place, since it did nothing yet; a process that finds
  the state in another format with no install to wait for fails and says to run
  the command again. The diagnostics `builds health`, `status` and `du` hold no
  use, so they can show what an install waits for, and they fail on a state in
  another format. An install moves each host to the format too:
  `builds host setup-here`, which install runs on a host, stamps the host's
  state with the program's format before it reads any state, so a host whose
  state has the earlier format takes the new builds.
