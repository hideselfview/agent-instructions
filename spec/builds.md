# builds

**This document is a draft.** It records what the person has said about builds
so far, and parts of it are wrong. The coding rules in agent-instructions
outrank it: where it states a behavior that a rule forbids, the rule holds and
the text here is a mistake.

builds is the command-line program, in agent-instructions (scripts/builds),
through which the person's coding agents work on this Mac and its build hosts.
It hands out worktrees, hands every build and test to Bazel, keeps the work
lists of each project, reviews each branch against the coding rules, and lands
the branch on main. The spec states what builds does as an agent or the person
sees it: the behaviors and the rules builds enforces. It says nothing of how
builds does them; the code and its module comments say that. `builds help` says
how an agent uses each command, and nothing of how builds works inside.

The spec uses these words:

- **project**: a set of repos that share one set of lists, such as bae (the
  repos bae and coven) or builds (agent-instructions). A repo can be in more
  than one project: agent-instructions is in bae and in builds.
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
- `builds main sync` fast-forwards in the same way the main checkout of each
  repo of the project `--project` names, or of every project. It needs a name,
  from `--by` or the claim of the worktree it runs in, only to put such a
  question on the stack.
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
  file for minutes and loads the Mac's disk, which no scheduler limits. The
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

- A hook on the Bash tool refuses a command that starts `builds review`,
  `builds land`, `builds bazel`, scripts/cargo.sh, bazel or bazelisk detached
  from its shell, so that no build outlives the agent's watch of it. Without the
  refusal, an agent's `builds bazel test ... > LOG 2>&1 &` leaves the build with
  no task that tracks it, and the build keeps its place and its processes on a
  stale commit when the agent commits again and starts a new build.
- The hook refuses a lone `&` that ends the command or the list or pipeline it
  belongs to (`a && builds bazel test ... &`), `( ... &)` and `( ... ) &`,
  `nohup`, `setsid`, and `disown` in a command that runs one of these. `&&`, and
  the `&` of a redirection (`2>&1`, `&> LOG`), pass.
- The refusal tells the agent to run the builds command alone as a background
  task of its client and to read its output when the task ends.

## Worktrees and claims

- builds hands an agent a side worktree with a fresh branch from origin/main,
  and claims it for the agent so no other session takes it. Two agents never get
  the same worktree.
- In a claimed side worktree, builds refuses an agent's bazel, review, land,
  checks and item commands on any branch but the branch of the item that runs
  there.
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
- `builds new` hands out the free side worktree that built most recently, by the
  newest write in its Bazel output base, and adds one when none is free. The
  next cleanup deletes a free worktree's output base (Disk). Besides
  `builds retire`, only the cleanup's floor removes free worktrees (Disk): under
  the floor, it retires them, the least recently built first, and those with no
  output base before the others. A worktree is not free while an agent that
  builds started still runs in it, even after the agent landed and builds
  released the worktree's claim, so two agents never work in one folder at once.
  The worktree becomes free when that agent's process ends.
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
- Work that restarts on a branch that origin/main moved past rebases on
  origin/main before its first build or test run. `builds agent resume` fetches
  origin in each worktree of the agent, and for each branch that lacks commits
  of origin/main, its message tells the agent to rebase the branch first and
  says how many commits it lacks. `builds item take` of a worktree it did not
  make, one that the item kept or that `--worktree` names, prints the same line
  for that worktree. A fetch that fails fails the command.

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
  other item is open. Speed work that measures (profiling, benchmarking, timing
  a build) waits in the backlog, because it needs a quiet machine.
- A build-speed problem is a cause, confirmed in the logs or the code, that
  slows builds or wastes the hosts' CPU, memory or disk. Its fix is queue work
  placed first. While a fix is open, the coordinator stops the running feature
  agents (their items keep their worktrees) and holds their items on a condition
  that it ends once the fixes land. Work that moves load off the Macs, and
  module splits that cut rebuilds, count as speed work.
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
- The agent keeps working through the commands it runs in the background: when
  it ends a turn while one runs, Claude Code starts its next turn when the
  command finishes. Claude Code stops a background command after the time limit
  of its Bash call, 10 minutes when the call gives none, so builds gives every
  such call of the agent Claude Code's longest limit, 2 hours unless
  BASH_MAX_TIMEOUT_MS sets another, whatever limit the agent asked for. builds
  refuses to start an agent when the rules checkout lacks the hook that sets the
  limit.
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
- builds sends a running judge each notice at the inbox that the judge's process
  binds. When that inbox is gone, builds resumes a judge that it started, and
  starts a judge in place of one that a session registered by hand, which stays
  the judge until the new one runs `builds judge listen`.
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

- builds runs no compile or test of a Bazel target itself. Bazel turns each
  build and test into actions, and one NativeLink scheduler runs every action on
  a worker on a Mac or on a cloud box, an AWS spot instance. The scheduler and
  the store run on one Mac, which `builds host nativelink-server <name>`
  records: this Mac with no record, or a Mac host. Every other Mac reaches them
  through a relay over the cable, and every Mac's workers and Bazel clients
  reach them on 127.0.0.1. Agents still start builds with builds' commands,
  which hand them to Bazel: `builds bazel <verb> [<args>...]` runs Bazel in the
  caller's folder with the verbs build, test, run, query, cquery, aquery, info
  and shutdown, and refuses every other verb. The repo's .bazelrc sends every
  action of a build, test or run to NativeLink. Every Bazel server builds
  starts, for a worktree or for the trees `--affected` compares, takes the same
  startup options, so that idle and busy servers leave this Mac's memory
  pressure normal and its worker keeps taking actions. A server's heap grows to
  2 GB at most (`-Xmx2g`): NativeLink runs the actions, so a server needs memory
  only for analysis and a build's bookkeeping, the most a server held after a
  full garbage collection was 1.1 GB, and Java would else let each grow to a
  quarter of the Mac's memory. A collection gives macOS the free heap back
  (`-XX:MinHeapFreeRatio=10`, `-XX:MaxHeapFreeRatio=30`), since a server would
  else keep the heap its largest build needed, and an idle server runs a
  collection every minute (`-XX:G1PeriodicGCInterval=60000`), because the free
  ratios act only when a collection runs and an idle server would run none. A
  server exits after 15 idle minutes (`--max_idle_secs=900`), which keeps it up
  between an agent's commands and frees its memory once the agent stops. A
  build, test or run gets its priority and an invocation id, and fails before
  Bazel starts when the scheduler is not ready
  (`/Volumes/Builds/nativelink/READY` is missing, or the scheduler gives no
  answer to its health check on 127.0.0.1:50051 within 2 seconds); nothing runs
  locally instead. No build output comes to this Mac unless the command asks for
  it: builds downloads only each test's test.log and test.xml, and `--download`
  downloads the outputs of the targets the command names. Bazel prints each
  failed test's log and each test target's time. While Bazel runs, a folder in
  `/Volumes/Builds/.invocations` named for the invocation id holds a file that
  names its checkout, repo, project, claim, agent and command, and the event
  file that builds asks Bazel to write (`--build_event_json_file`); the
  invocation deletes the folder when Bazel ends, and `builds fix` deletes one
  whose builds process is gone.
- A restart of the server fails no running build: the build waits for the server
  and runs again the actions the server was running. The `remote` config of each
  repo's .bazelrc has Bazel call a server that does not answer again for about
  four minutes (`--remote_retries=30`, `--remote_retry_max_delay=10s`).
- No agent runs a build or test only to measure it: agents measure from
  NativeLink's action logs and from the builds the work runs anyway.
  `builds bazel` refuses what reruns cached work or skips the cache, with a
  message that states that rule: `clean` and `expunge`; the flags
  `--noremote_accept_cached`, `--noremote_upload_local_results`,
  `--nocache_test_results` (also `-t-`), `--runs_per_test` and `--nocache`, and
  `--remote_accept_cached`, `--remote_upload_local_results` and
  `--cache_test_results` set to a false value; and an agent's build, test or run
  of a detached HEAD, which is a commit other than the checkout's own, except
  during a rebase, cherry-pick or revert.
- No agent runs a build only to confirm that other targets still build after a
  change to build plumbing: toolchains, Bazel config, routing, flags, platforms
  and dependency pins. Its checks are the hook, the landing check and the builds
  its own tests need. The next build that real work runs checks the rest, and
  whoever meets a break there fixes it then. `builds bazel` cannot tell such a
  run from any other build, so it refuses nothing here.
- No agent builds or tests the whole repo. `builds bazel` refuses an agent's
  build, test or run of a target pattern that covers every package of the repo,
  such as `//...`, `//...:all`, `...` at the repo's top, or a package prefix
  with no package outside it, and tells the agent to name targets or use
  `--affected`. The person's commands pass.
- `builds bazel build|test --affected` builds or tests every rule of `//...`,
  not tagged `manual`, whose definition or inputs the branch changes, from its
  merge base with origin/main to the files as they are, committed or not, with
  its untracked files. builds compares the two target graphs with the pinned
  bazel-diff, which it downloads on first use, so a change to a BUILD or .bzl
  file, MODULE.bazel or Cargo.lock reaches the targets it alters and no others,
  and a change to .bazelrc reaches none. builds skips each target this Mac's
  platform cannot build, as `//...` does, and runs no Bazel when the changes
  alter no target.
- No Bazel command outlives its client. While it waits for Bazel's client,
  `builds bazel` ends the client with a SIGINT when SIGTERM, SIGINT or SIGHUP
  reaches it (not for a SIGINT from the terminal it runs in the foreground of,
  which reaches the client itself), which makes Bazel cancel its server's
  command, and then ends with the signal. A client that is still there 15
  seconds later gets the SIGINT again, and one still there after 60 seconds gets
  SIGKILL. A server whose command ended with its client takes the checkout's
  next command at once.
- `builds bazel build|test|run` asks the scheduler every 30 seconds whether the
  steps of its run can run. When steps that have waited 2 minutes ask for
  properties (OSFamily, cpu_arch, xcode_build, pool, signing, host, and counts
  of cpu_count, simulator and display) that no connected worker offers and that
  no cloud box that builds starts would offer, and its run is the only run on
  this Mac whose steps wait for the scheduler, it cancels the run as above and
  fails with a message that names the properties the steps ask for and the
  properties the workers offer. The scheduler's queue names no run, so with
  another run waiting, builds cannot tell whose steps they are and cancels
  nothing. With no worker connected, builds cancels nothing.
- An agent builds, tests and installs with `builds bazel`, which adds the run's
  priority and the pause to Bazel and passes the rest to it. builds runs no
  cargo or other heavy command for an agent: cargo's update of Cargo.lock and
  cargo's subcommands that only read the workspace run as cargo itself, and a
  command that uses many cores runs as itself.
- The person's own build goes first: `builds bazel --person`, and every
  `builds bazel` in a main checkout, passes the highest priority (3) to the
  scheduler, which runs each of its actions before every other waiting action.
  The checks that a commit's hook or `builds land` runs in a worktree pass 2,
  since the commit or the landing waits on them. Any other build in a worktree
  whose running item is placed first in the queue passes 1, and every other
  build 0. The scheduler never stops a running action, for the person's build or
  any other. The priority is part of no action's cache key, so the person's
  builds and the agents' builds share every cached action.
- A `builds simulator run`, which runs a command outside Bazel, and each test
  action that runs in a simulator lease one device each and share none. When the
  run ends, builds ends the apps that run in the device (`simctl terminate` of
  each) and uninstalls each app that is not Apple's (`simctl uninstall` of each
  bundle id of `simctl listapps` that is not `com.apple.*` and has
  `ApplicationType = User`), so an idle device holds only the simulator's own
  processes and apps, and no data container of a test app. A run that ended
  fails, naming the device, when either fails. `builds host list` shows, for
  each Mac's NativeLink worker, whether it is connected to the scheduler, how
  many of its slots run actions and its counted resources, as the scheduler
  lists them.
- A host's record says whether it keeps simulator devices
  (`builds host simulators <name> keep|none`); this Mac always keeps them. The
  builds daemon shuts down each device on a host that keeps none that no run
  leases.
- `builds pause --why TEXT` holds every new Bazel invocation that builds, tests
  or runs, and every new `builds simulator run`, except the person's, and
  `builds resume` ends the hold. Each waits before it starts and says each
  minute that builds is paused, by whom, since when and why; none fails or times
  out. One that has started finishes. `builds agent run` and
  `builds agent resume` refuse while builds is paused, naming the pause.
  `builds host list` and the dashboard show the pause on their first line.
  `builds bazel --person ...` marks one command as the person's until it ends,
  and that command runs while builds is paused, since the pause holds the
  agents' work and never the person's live build.
- A `builds simulator run` and its command, and the processes of the simulator
  devices builds boots, run 5 nice values below the process that started them,
  so the control processes (the agents' sessions, `builds fix`, the dashboard
  daemon and ssh) keep their share of the CPU when a host is oversubscribed,
  whatever nice value they run at themselves. When builds boots a simulator
  device it lowers the device's `launchd_sim`, which launchd starts and whose
  processes inherit its priority, by 5 nice values, whoever boots it, since the
  device stays booted for later runs.
- builds keeps exactly the number of simulator devices booted that the person
  sets, one unless they change it, and never boots or shuts one down on its own
  account: no wait, idle time or load changes the number.
  `builds simulator devices <count>` writes the count (`devices-N` in the file
  `live-rule` beside the lists' folder, and 1 when the file does not exist) and
  keeps each host to it at once: it boots the devices below the count that are
  shut down, making one that does not exist from the type of another of builds'
  devices, and shuts down each idle device above it. A device above the count
  that a run leases shuts down when the run ends. `builds simulator devices`
  with no count prints the count and how many devices are booted on each host
  that keeps devices. The daemon keeps that many booted from then on in each
  round, and boots one that crashed or that a process outside builds shut down.
  A host that keeps no simulator devices has a count of 0: the daemon shuts down
  each device that no run leases. The dashboard's "iOS simulator" line under the
  hosts table shows the devices booted now on every host that keeps them and the
  actions that wait in the scheduler's queue for a simulator. When the daemon
  cannot boot or shut one down, the dashboard's top bar names the host and shows
  the error until a later round succeeds. When it cannot read the hosts or the
  count, it changes nothing, and the top bar shows that error for every host
  until a later round reads them.
- builds logs every create, boot, shutdown and delete of its simulator devices
  on each host, with what asked for it: builds, with the job and the reason, or
  another process. Another process, such as xcodebuild, which shuts a device
  down and boots it again when its test process dies, tells builds nothing, so
  the builds daemon compares each host's devices with the states it saw last,
  every round, and logs each change that builds did not make, with the state it
  found and the run that leased the device then.
- Each checkout builds into its own Bazel output base on the build volume
  (/Volumes/Builds), and every file a build writes goes there, never to the
  system's temporary folder.
- No build sets CARGO_TARGET_DIR or another CARGO\_\* variable.
- No Mac that builds uses sleeps while builds works on it or for it.
- A host at an IPv4 address that accepts no connection on ssh's port within 1
  second counts as down at once, instead of after ssh's 10 seconds. builds
  reaches a host at the target recorded with `builds host add`; for the host
  that the cable joins, the target holds the cable's address.
- One content-addressed store, which the scheduler serves to every host, keeps
  each action's inputs and outputs by their hashes. An action that any host ran
  before is a cache hit in any folder on any host, so every folder starts warm.
  The store keeps at most 230 GiB of files and 2 GiB of action results, each Mac
  worker's copy of the actions' inputs at most 10 GiB or what
  `builds host worker-cache` records for its Mac, each display worker's at most
  10 GiB, and each cloud box's copy, on its cache volume, at most 160 GiB, each
  evicting the least recently used first. A cloud box's worker also keeps an
  executable copy of each file of its copy that an action takes as an executable
  input, and deletes it when it evicts the file, so the two take at most 320 GiB
  of the box's 400 GiB cache volume and leave the rest to the running actions'
  folders and the free-space floor.
- Each Mac's worker offers its Mac's share of the cores, rounded. A share under
  100% leaves the rest to the agents' sessions and the person's apps. A Mac's
  share is 70% until `builds host core-share <name> <percent>` records another
  one for it, this Mac (`local`) included, from 1% to 200%. A share above 100%
  offers more slots than the Mac has cores, because a step spends part of its
  time waiting on its inputs and outputs. The command also gives that Mac's
  workers their new cores at once: each worker whose cores changed finishes its
  running actions and restarts, and no server restarts. Removing a host forgets
  its share. Each action takes from its worker the cores it asks for, and the
  worker holds it to them, or to one core when it names none: rustc, cargo build
  scripts, make and Rust's test harness use no more cores at once than the
  action asked for. No target asks for more than 4 cores. A worker also offers
  counted resources: the simulator devices its Mac keeps booted, and a display,
  which each Mac's display worker offers (Shots). Each action names what it
  needs, and the scheduler runs it only on a worker where that is free, the
  oldest action first. The other actions wait in the scheduler's queue. An
  action that asks for several cores starts about when that many cores of one
  worker free up: once it has waited 10 seconds while younger actions took the
  cores that freed, the scheduler gives one worker that fits it no other action
  until it fits, for at most 10 minutes.
- Each Mac's worker keeps a copy of the actions' inputs large enough that it
  rarely fetches an input again, since a full copy spends the worker's cores on
  linking and unlinking files. Its cap is 10 GiB until
  `builds host worker-cache <name> <GiB>` records another one for it, this Mac
  (`local`) included, from 2 GiB to 1 PiB. `builds host worker-cache local 60`
  and `builds host worker-cache m1 25` record the caps chosen for the two Macs:
  m1 runs the server, whose store of at most 230 GiB shares its build volume,
  which keeps about 38 GiB free with both full, above the floor of 30 GiB. The
  command also gives that Mac's worker its new cap at once, and removing a host
  forgets it. A display worker has a copy of its own, of at most 10 GiB.
- This Mac's (`local`) main worker places each action's inputs from a cache of
  whole directories, up to 10,000 of them, in place of one link per file, to
  lower the worker's own CPU per action. The other workers place them one file
  at a time.
- Only this Mac's keychain holds the person's signing identity, so an action
  that signs with it asks for signing, and only this Mac's worker offers it.
- A Mac worker takes no new action while its Mac's memory pressure is above
  normal: the scheduler gives the action to another Mac's worker that has room,
  or keeps it in its queue. A Mac short of memory so finishes its running
  actions instead of compressing and swapping for more. When a Mac's memory
  pressure level cannot be read, its workers take actions and each action fails
  with the reading's error, which the build shows.
- A Linux worker, on a cloud box, takes each action it is offered, and the
  action waits while Linux's memory is short: while /proc/pressure/memory says
  that a task stalled on memory for more than 10% of the last 10 seconds
  (`some avg10` above 10). When that file cannot be read, the action fails with
  the reading's error.
- Each worker logs every action's worker (`NL_WORKER`), tool, the cores it asked
  for and used, its wall time and its peak memory. A script beside a Mac's
  workers sums by kind of action every `actions.log` below
  /Volumes/Builds/nativelink/logs, where the server's Mac also keeps the Linux
  workers' logs, and from that sum the person raises the cores and requests.
- Each Mac worker's actions also log the worker process's own CPU: when an
  action ends, and at most once a minute for each worker, a line in
  `worker-cpu.log` beside that Mac's `actions.log` gives the CPU seconds the
  NativeLink process has used since it started, with its start time, so a
  restart begins a new count. The script prints for each worker the CPU its
  process used between its readings, and that CPU per action and per hour.
- The peak memory a worker logs counts every process the action starts, those in
  another process group too, such as the test that Bazel's test setup starts in
  one.
- Every memory figure that builds measures and shows (an action's peak and a
  build process's on the dashboard) is the memory that the processes take from
  their machine's memory in use, so the figures add up to what the machine uses.
  On a Mac that is each process's resident anonymous memory, plus its compressed
  memory at the share of its size that the compressor occupies at that moment.
  On a Linux worker that is each process's resident anonymous memory. builds
  never shows a process's physical footprint, which counts compressed memory at
  its uncompressed size. A log line says which way its peak was measured, and
  the summary counts only the peaks of memory in use.
- Each worker runs every action 5 nice values below its own process, so the
  agents' sessions, the dashboard and ssh keep their share of the CPU when a
  host is busy.
- Each Mac worker runs in the logged-in desktop session of its Mac, so its
  actions reach the simulator and the window server, and gives each action the
  Xcode that the action names. No Mac worker runs an action without that step: a
  worker's environment is not part of an action's cache key, so a result made
  with another Xcode would enter the shared cache. Each worker's entrypoint runs
  `builds worker-action` with the action's command.
- A Linux worker has no Xcode, so Swift, C that builds with Apple's SDK, and
  every link of an Apple target run on the Macs.
- A test, or a build with `--config=check`, except the shots test of
  `builds shots take` and the doc tests, runs its Rust (compiles, clippy, lints,
  test binaries and the tests) on a cloud box while a box's worker is connected
  to the scheduler: `builds bazel` adds the repo's `box` config, which sets
  `--//bazel/config:rust_exec=linux` and selects the Linux platform of the boxes
  (`--extra_execution_platforms=//bazel/platforms:linux_<cpu>`). builds adds the
  config only while a connected box states the `cpu_arch` of that platform: a
  box of another `cpu_arch` takes none of the platform's actions, so the Rust
  stays on the Macs, and the first line says so. A `box` config that selects no
  platform takes any box. A `box` config whose `--extra_execution_platforms` is
  not of that form makes `builds bazel` fail, naming the flag. A build with no
  box connected runs its Rust on the Macs (`rust_exec=macos`, the default),
  which is where builds' own Linux binary compiles too, and any other build runs
  it where the repo's `box_exec` config puts it (below). A doc test, which runs
  the rustdoc of the platform it runs on, always compiles and runs on the Mac.
  `builds bazel` says on its first line where the Rust runs. A compile has one
  cache entry whichever box ran it, and the entries of app builds stay apart
  from it because their configuration differs.
- Any other build (`builds bazel build`) gets the repo's `box_exec` config while
  a box with the `cpu_arch` of the platform that the `box` config selects is
  connected, when the repo declares one. That config moves the steps it names to
  the box, such as every step of bae's or agent-instructions' builds that can
  run on Linux, and keeps the target platform. A repo whose `box` config selects
  no platform gets no `box_exec` config, since builds cannot tell which box can
  run its steps. A `box_exec` config that selects a platform of another CPU
  makes `builds bazel` fail, naming the platform. The first line says where
  those steps run.
- `builds bazel` adds neither the `box` nor the `box_exec` config to a command
  that sets a `rust_exec` build setting to `macos` itself. Both configs select
  the boxes' platform, which would take the command's C steps, and the Mac's
  compiler cannot run the box's linker.
- builds' program also builds for Linux on x86-64
  (`--platforms=//bazel/platforms:linux_x86_64`), for the Linux workers, which
  are x86-64 cloud boxes. A box's worker states `cpu_arch` x86_64, and the
  platform's `cpu_arch` is the same, so a box takes the actions that its
  platform names. On Linux, it runs `builds worker-action` and `builds version`.
  Every other command needs macOS and fails, naming itself and saying that it
  runs on macOS only.
- No build on a Mac compiles builds' Linux code, so agent-instructions declares
  a check test that builds builds for linux_x86_64. `builds land` runs it for a
  change that alters builds, and fails one that does not compile there. The
  compile takes more than the commit hook's 45 seconds, so the check is tagged
  `no-hook` and the hook skips it.
- A test action whose environment names a simulator device type
  (`BUILDS_SIMULATOR_TYPE`) runs in one of the simulator devices builds keeps
  booted on its Mac, of that type, which builds leases to that action alone and
  names in `BUILDS_SIMULATOR`. The action asks the scheduler for one of its
  worker's counted `simulator` devices, and the worker counts the devices kept,
  so a lease waits only while a `builds simulator run` leases a device. Before
  the command runs and when it ends, builds ends the apps that run in the device
  and uninstalls each app that is not Apple's, so an action never finds the apps
  of one that the worker killed, as for its time limit; when builds cannot, the
  action fails, naming the device.
- A Linux worker offers no simulator and no display, so the scheduler gives it
  no action that asks for one. When an action on a Linux worker still names a
  simulator device type, `builds worker-action` fails it, naming the action.
- The server listens on its Mac's loopback address alone, so it starts and runs
  whether or not the cable between the Macs is up. A relay on each Mac carries
  the other Macs' connections to it over the cable.
- builds starts a cloud box when the actions waiting on the Macs, and the Linux
  actions waiting while no box runs, have waited 15 minutes between them: the
  Macs are full. It starts one more once the newest box has connected and the
  combined wait of the waiting Linux actions is at least 15 minutes and higher
  than when the box connected, up to the boxes the account's spot quota allows.
  It ends a box's instance after 10 minutes with no action. A start asks for
  each type that the quota's vCPUs, less those of the running boxes, cover, the
  largest first, and at 32 vCPUs c7a.8xlarge, c6a, m7a, then m6a (AMD, where a
  vCPU is a core), in the zone of the box's cache volume, then in the next box's
  zone. When no zone has room, or the running boxes leave no type's vCPUs of the
  quota, builds tries again 10 minutes later and starts no on-demand instance.
- A box has 32 vCPUs, or 16 when the account's spot vCPU quota covers less than
  32\. The quota covers as many boxes as it has that many vCPUs, at most 10, and
  `builds cloud-worker quota` prints the size and that count.
- A start by hand may name another size,
  `builds cloud-worker start <n> --vcpus 64`, which asks only for the types of
  that size: at 64 vCPUs c7a.16xlarge, c6a, m7a, then m6a. The box uses box n's
  cache volume, as any start of box n does, and its worker offers its cores less
  4\. The job's starts keep to 32.
- A box that AWS takes back loses its running actions to other workers, and the
  build goes on.
- A box offers its cores less 4, since it runs nothing else.
- A box runs Debian 13 (trixie) amd64, the image of the SSM parameter
  `/aws/service/debian/release/13/latest/amd64`. Debian's default user is
  `admin`, so builds' ssh to a box names `admin`, and cloud-init's
  `ssh_authorized_keys` gives the tunnel's key to that user. The image's root
  device is `/dev/xvda`, which the launch template sizes. Debian's
  openssh-server has both `ssh.service` and `ssh.socket`, and the boot script
  stops both, installs the box's host key and starts `ssh.service` alone.
  cloud-init makes no host key (`ssh_genkeytypes` is empty). The boot script and
  setup.sh need `udevadm`, `stdbuf`, `blkid`, `lsblk`, `mkfs.ext4`, `flock` and
  `useradd`, which the image has (the packages udev, coreutils, util-linux,
  e2fsprogs and passwd). setup.sh installs pkg-config, unzip and libasound2t64
  with apt when one is missing: build scripts such as alsa-sys's run pkg-config
  over their sysroot's files, Android's library archives need unzip, and a test
  that links ALSA loads its runtime library.
- A box's worker reaches the scheduler and the store through an ssh tunnel that
  the server's Mac keeps up to it. The same Mac copies the box's action log to
  /Volumes/Builds/nativelink/logs/cloud/<n>/actions.log, and logs each start,
  type with no room and end in /Volumes/Builds/nativelink/logs/cloud/starts.log.
- `builds cloud-worker setup` first builds builds for Linux in the caller's
  checkout of agent-instructions with `builds bazel`, which runs all of that
  build on the Macs, so setup needs no box's worker to work. `builds bazel`
  refuses that build where it refuses any other, such as an agent's in a
  worktree claimed for another branch, and setup's error then names the refusal.
- `builds cloud-worker setup` puts the worker on every box's cache volume, and
  `builds cloud-worker start <n>` and `stop <n>` start or end one box by hand.
  Setup copies files to a box only once the box's sshd serves the volume's host
  key, which the box's boot script installs, and records that host key.
- `builds cloud-worker load` prints one line of JSON: the boxes' state file and
  each running box's cores, load, CPU use, memory, swapped pages and free space
  on its cache volume, read over the box's tunnel, or why a box gave none. The
  dashboard reads the boxes with it.
- builds keeps the AWS access key only in
  `~/Library/Application Support/builds/cloud-worker/aws-credentials` (mode
  0600\) on the server's Mac. `builds cloud-worker credentials` reads the key
  from the terminal, on either Mac, and writes it there.
- The CloudFormation stack in scripts/builds/cloud-worker/stack.yaml needs the
  account's default VPC in us-east-1: its security group names no VPC, so AWS
  creates the group in the default one, and the stack fails to create in an
  account with none.
- `builds host list` shows each box's line: its state, why when it is
  unavailable, its type and its slots in use.

## Shots

- A repo's `.shots` names the apps that take shots (mac, ios, android and web)
  and gives the checker's settings. Each mac, ios and android app's platform has
  one Bazel test tagged `shots-<platform>`, which takes the shots:
  `builds shots take <repo> <ref> <prefix>...` runs it on NativeLink with the
  selected scenes and their boards' sizes, and compares what it wrote with the
  boards on this Mac. A prefix starts with its app's name. Bazel keeps each
  test's result, so a take of files that did not change takes no shot again. The
  target's `timeout` limits the test, and a Mac harness gives each scene 90
  seconds. builds takes no web shots, so a web app has no shots test.
- The shots of a branch and of its merge base are drawn in one environment: a
  Mac's macOS and Xcode builds for mac, its Xcode and iOS simulator runtime
  builds for ios, its system and architecture for android. Each worker offers
  its Mac's name as the property `host`, and a repo's Mac and iOS shots tests
  ask for the Mac that `builds shots take` names: the Mac of the environment of
  the merge base's cached run, else this Mac. builds takes the merge base's
  shots in a worktree it keeps detached at the merge base,
  `<repo>-worktrees/shots-base`.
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
- macOS's fseventsd never grows to gigabytes because of builds' file churn.
  `builds host setup` stops fseventsd's history of the build volume's file
  events with a `no_log` file in the volume's `.fseventsd` folder (macOS reads
  it when it mounts the volume), and writes `/etc/sudoers.d/fseventsd`, which
  lets the Mac's user run `killall fseventsd` through sudo with no password and
  nothing else. `builds fix` restarts fseventsd on each host where its resident
  memory passes 1 GiB, using that rule, and logs the restart. The history of
  every other volume stays on, so the restart covers what the file leaves.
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
  fixes a main that does not build, the take says that origin/main is broken in
  that lane and goes on with the branch. The branch's run then lists the
  findings and warnings of each scene the merge base declares without failing on
  them, since the merge base rendered none of those scenes, and `builds land`
  names those scenes. The lane passes or fails on its other scenes.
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
- An iOS shots run launches the shots host app on its simulator once. The app
  shows the run's scenes one after another. Before it shows the next scene, it
  closes the scene's windows, drops the scene's view state and dressing, and
  waits for the keyboard to go down, so no shot contains anything of the scene
  before it. A scene that fails gives its reason and the run goes on to the next
  scene. When the app stops answering, the run launches it again for the scenes
  it has not shown. When the UI test's own process ends and xcodebuild starts
  the test again, the run fails at once and names the scene the test was on.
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
- No agent draws a board or takes a shot itself: it takes shots with
  `builds shots take` and asks builds for a picture with `builds shots picture`.
  builds gives the picture from any cached run of the commit that took the
  scene, and with none takes the scene's shots first, which records nothing of
  the branch. builds refuses a scene that the commit declares no shot of.
- Before an implementing agent lands a branch that changes a screen, it opens
  the pictures of a sample of the scenes the branch changes, and its report
  names them.

## Commit checks

- In a Bazel repo, the repo declares its checks in Bazel: `//:format` formats
  files, `--config=check` adds the lint aspects and runs the tests tagged
  `check`. builds reads no list of checks there.
- The pre-commit hook refuses a staged file that also has unstaged changes,
  formats the staged files with `bazel run //:format` and stages them again, and
  compares the target graph of HEAD with the staged one. It runs through Bazel
  the check tests the staged files alter, and the lints of the rules whose own
  definition or source files they change; of those, it builds and tests only the
  targets that read a staged file other than build plumbing (and, when a staged
  change deletes a file other than build plumbing, every target whose own
  definition or sources differ), and only analyzes (`--nobuild`) the rest, so a
  commit of only build plumbing formats and analyzes, and builds and tests
  nothing. The hook skips a target tagged `no-hook`, which its repo gives a
  check that takes too long for a commit to wait on; `builds land` and
  `--config=check` run such a check as every other. The hook and `builds land`
  refuse a target the change alters that asks NativeLink for more than 4 cores.
  The hook also refuses while a file those checks read differs from what is
  staged, since Bazel builds the working tree. Then it runs the checkout's own
  `scripts/hooks/pre-commit`, for a check that no Bazel target can be.
- `builds bazel test --config=check --affected` checks a whole branch without
  moving HEAD.
- A repo with no MODULE.bazel declares no checks.
- agent-instructions' scripts/hooks/pre-commit refuses a commit that changes the
  text `builds ack` shows agents and adds no entry to the help changelog, since
  only the index and HEAD show what a commit changes.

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
- A reviewer reads only the lines people wrote, whatever commits hold them
  (decisions #1455, #1478). No review reads a lockfile, or a file that the
  `.gitattributes` at the branch's head marks `linguist-generated`: each repo
  marks there the files a generator writes whole. A moved file gives its changed
  lines, and a moved file with no other change gives its two names. Of Swift,
  Kotlin and Rust files, builds leaves out each import line that the change adds
  or removes, and each removed and added line that differ only by an access
  modifier or a Swift `Sendable` conformance. A file the branch deletes, and a
  hunk that after this only removes lines, go to no reviewer. A hunk that still
  adds or changes lines keeps its removed lines. A branch that leaves no written
  line needs no review.
- builds prints with each review run what its reviewers did not read, by kind,
  and each reviewer's prompt names those kinds.
- A group that holds an open finding still judges it after a fix that only
  deletes lines, from the code in its checkout.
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
- A SIGTERM, SIGINT or SIGHUP that ends `builds land` before it pushed puts the
  worktree back on the branch, or the commit, where the landing began. After the
  push the signal ends the process as it is.
- Land takes the project the worktree's claim names, else the one `--project`
  names, else the one project that has the repo. When two projects have the
  repo, land refuses unless the claim or `--project` names one. Land also
  refuses a `--project` that differs from the claim's project.
- Before it fetches anything, land refuses: uncommitted changes, an unclaimed
  worktree, a branch with unreviewed changes, unsettled or open findings, and a
  board edit whose shots no passing `builds shots take` of the branch ran.
- Before it fetches anything, land also refuses a landing that undoes lines that
  another landing put on main after the branch began, such as a rebase whose
  conflict took the branch's old side, unless a message of the landing's commits
  names the landed commit by its subject or its id. Land names each landed
  commit the landing undoes, with its files. When git keeps no record of where
  the branch began, land says that it cannot check this and lands.
- In a Bazel repo, land checks the result with `--config=check`: it builds and
  lints the Rust targets that the result changes against origin/main and that
  read a changed file other than build plumbing (when the result deletes a file
  other than build plumbing, every target whose own definition or sources
  differ), runs the altered tests tagged `check` that read one, and only
  analyzes (`--nobuild`) the other altered targets, so a branch that changes
  only build plumbing (MODULE.bazel and its lock, .bazelrc, files under bazel/,
  BUILD files, Cargo.toml and Cargo.lock, the crate universe's lock, patches)
  builds and tests nothing; it builds no app; in a repo with no MODULE.bazel, it
  runs no check. It pushes nothing when a check fails. When origin/main moves
  meanwhile, land fetches and tries again.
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
- `builds land` takes a branch that edits a board only when passing takes of
  `builds shots take` ran the shots of each board it edits, in each app that has
  them, and every other shots prefix of those apps that the branch's takes ran
  since its merge base, unless someone recorded why the branch drops that prefix
  (`builds shots take --drop`). A drop never removes a board's own shots. The
  shots a take makes of the merge base, to compare with, and those
  `builds shots picture` takes add no prefix. A web app has no shots test, so a
  web board needs no take.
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
  prints nothing and runs sudo only to restart fseventsd. The fixes are:
  releasing a claim that nothing holds (no item runs there, no commit
  origin/main lacks waits, no file is uncommitted and no `git commit` runs),
  releasing the claim of a worktree that holds nothing origin/main lacks and
  that nothing has moved for 2 hours and stopping the item marked running there,
  fast-forwarding each project's main checkout, ending the reviews whose change
  landed or whose branch is gone, telling each judge of the findings that wait
  and starting a judge for a project that has none, asking a host under the
  free-disk floor for a cleanup, deleting the run folders of ended runs,
  restarting fseventsd on a Mac where it holds over 1 GiB of memory, stopping
  the processes whose caller is gone and whose only work is what they print,
  loading again each NativeLink server or worker job that launchd has loaded
  with no process, loading again the cleanup service's job that launchd cannot
  start, and putting a your-step question on the stack for each Mac that lacks a
  setting that UI tests need.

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
  did not land, and one message for each Bazel run that stalls (below). When a
  run of `builds fix` fails, the dashboard shows why at its top until a later
  run succeeds. While a project has open work for the coordinator outside the
  backlog and no coordinator session runs, the dashboard's Waiting on you says
  the project has no coordinator.

- A Bazel run stalls when any of these holds, and the dashboard's daemon, which
  reads the runs, the workers and the queue every 5 seconds while a page is open
  and every minute otherwise, sends the coordinator of the run's project one
  message for each stalled run and each reason, through the path that carries a
  message about an ended agent. The message names the agent, the worktree, the
  command and the reason: (a) the count of its finished steps in Bazel's last
  progress line has stayed the same for 10 minutes and none of its steps runs
  (`M` of `(N actions, M running)`, 1 for a line with no such count unless it
  starts its action with `[Sched]`); (b) steps that have waited 2 minutes in the
  queue ask for properties that no connected worker and no cloud box would
  offer, while the run has steps that wait for the scheduler (each such run gets
  its message, since the queue names no run; with no worker connected, builds
  sends none); (c) the run's client has been up for 2 minutes with no event file
  of its command, which means it waits for its server's other command. A message
  that no listening coordinator received is sent again when one listens. A run
  that belongs to no project sends nothing.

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

- `builds status` and the dashboard list every worktree of every repo of every
  project, as `git worktree list` gives them for the repo's main checkout except
  those whose folders are gone (git marks them prunable unless they are locked),
  whether or not the worktree has built. A worktree's build folder is its Bazel
  output base, the one whose `DO_NOT_BUILD_HERE` file names the worktree. The
  dashboard measures an output base when it first lists the worktree and after
  each `builds bazel` command there that builds, tests or runs. It measures one
  output base at a time, apart from reading git, at macOS's background priority
  (the efficiency cores, with its disk reads slowed while other work needs the
  machine), and shows each size once it knows it. A worktree whose output base
  it measures again keeps showing the last size until it knows the new one. When
  it cannot measure an output base, the worktree's card says why and shows no
  size.

- The dashboard rereads a checkout's facts only when a change can have changed
  them, 300 ms after the last change, and never on a timer.

  - A change in a repo's common git dir marks only the branch and commits of
    each of the repo's checkouts, and rereading them runs no `git status`. The
    file stream reports the folder a file changed in, so a change to refs/ or to
    a file directly in the common git dir (HEAD, packed-refs, FETCH_HEAD,
    ORIG_HEAD, a lock file) marks them, and a change to logs/ or objects/ marks
    nothing. A change that adds or removes a worktree under worktrees/ makes the
    dashboard list the worktrees again.
  - A worktree's `git status` runs when a file of its own tree or a file of its
    own git dir changed, when the stream lost events, when the dashboard first
    reads the worktree, and when a read of its branch and commits has no earlier
    successful read of the worktree to keep the files count from.

- The dashboard, at http://127.0.0.1:7787/, shows a table of the hosts in one
  band with the title. The table has one header row (cores, load, cpu, memory,
  compressor, swap, free, slots) and one row for each host: this Mac as local,
  then each other Mac, then each cloud box, `cloud-1` to `cloud-<BoxCount>`. A
  Mac's row shows its name, its core count, its load averages with a line of the
  last ten minutes, the share of all its cores in use over one second as the
  host sampler's last round read it, its memory pressure level (normal, warn or
  critical), the memory its compressor takes of its total, the pages it swapped
  per second over the last minute, the free space of its build volume and its
  NativeLink slots that run actions of its slots. A running cloud box's row
  fills the same columns from builds' readings of the box, with the memory in
  use of its total in place of a pressure level and no compressor, and the free
  space of its cache volume. A box that does not run shows its state in place of
  its figures: off, starting, stopping, or unavailable with why, as
  `builds host list` words it (such as no setup or no spot room). When the
  dashboard knows no box, one row named cloud says why in place of the boxes'
  rows: unavailable (not set up) when the server's Mac has no state file of the
  boxes, unavailable with the reason the run job gives when the file lists no
  box, or state unknown with the error when the dashboard cannot read the boxes.
  A running box that builds cannot read, like a Mac that does not answer, says
  not answering, with why when the pointer is on it. The dashboard reads the
  boxes as often as it reads the scheduler. The band shows no hours or price of
  the boxes. Under the table, a chart for each running box shows its last ten
  minutes: the cores in use and the slots that run actions, counted on one scale
  with its core and slot counts marked, and its CPU share on the right edge, so
  the person sees whether the busy slots already fill every core; a Needs
  attention box, closed until the person opens it, with the count of its rows,
  that lists leftover work and each held or kept worktree; the actions table;
  under a Worktrees heading, each repo's worktrees; and the lists. Under the
  Actions heading, above the table, a line for each NativeLink worker, in name
  order, draws the worker's slots, one cell per slot, filled for each action
  that runs there, and the cores, simulators and display its actions hold, and a
  last line says how many actions wait in the scheduler's queue. The actions
  table has a header row (project, agent, action, count, waiting) that stays in
  view just below the top bar while the page scrolls through the table. Its
  first rows are the actions that wait in the scheduler's queue, one row for
  each request (the properties an action asks for and its priority), highest
  priority first, each with the meaning of its priority (person, hook or
  landing, placed first or normal, or the number when builds passes none such),
  what it asks for, how many actions make it and how long the oldest of them has
  waited; then a group of the Bazel invocations that builds runs, each with its
  project, worktree and command, and what Bazel's event file says of it so far:
  its top-level targets done of all (a test target is done when its test's
  summary comes) and how many failed, the targets still open, its actions done
  of all as Bazel's last progress line counts them, and each failed action and
  test. Bazel's event file times no running target or action, and says how many
  actions ran remotely and how many the cache answered only in its last event,
  after which builds deletes it, so the table shows neither. A row shows the
  project, the agent (the worktree) and the action, which takes at most two
  lines and ends in an ellipsis when it is longer. A click on a row (or Enter on
  the focused row) opens a dialog with the row's whole action, such as the full
  Bazel command line, its targets and actions done, its open targets and its
  failures, and the row's other columns; Escape, a click outside the dialog and
  its Close button close it. NativeLink's admin answers do not say which
  invocation an action is part of, so a waiting row names its priority instead
  of a project and an agent. Each Bazel run's row also shows how many of its
  steps wait for the scheduler now and how long it has had steps waiting, and
  its dialog shows both. Bazel's event file also gives how many steps run, the
  last progress line's M of `(N actions, M running)`, 1 for a line with no such
  count unless it starts its action with `[Sched]`, which builds uses to tell a
  stalled run. The count is the last progress line's `(N actions, M running)` in
  Bazel's event file, N less M, or 1 for a line with no such count that starts
  its action with `[Sched]`: the event file has no event for an action's
  scheduling, so the count stays at its last value until Bazel writes another
  progress line. The event file has no times for it either, so the time runs
  from when the dashboard first read the run waiting, without a break: it starts
  again when a reading finds the run waiting no step, and when the dashboard
  restarts. A reading that cannot read a run's event file shows the run's count
  as unknown and keeps its time. The dashboard reads the scheduler every 5
  seconds while a page is open and every minute otherwise. The action's text
  wraps within its column, so the table keeps the width of its panel at any text
  length. The dashboard's buttons that change state work only from this Mac.

## Disk

- builds keeps a floor of 30 GiB free on the build volume. When it has less, the
  cleanup's floor deletes, the least recently used first, until the volume has
  the floor plus a margin of 20 GiB free. Under the hard floor of 10 GiB, builds
  refuses to start a build rather than let it run out of space halfway. The last
  bullets of this section name what else the cleanup deletes.
- The floor deletes in this order, each step only while the volume has less than
  the floor plus its margin free:
  - the least recently used first: each DerivedData entry, each shared cache's
    entry and each entry of Bazel's repo contents cache;
  - each free side worktree, retired whole, the least recently built first.
- The floor never deletes what something wrote or used in the last 30 minutes,
  what a build or a process uses, or a main checkout's builds, which the person
  runs and tests. A main checkout's builds include each DerivedData entry whose
  `info.plist` names a workspace in that checkout. When everything left is one
  of these and the volume is still under the floor, the floor warns and names
  the biggest folders.
- Bazel's repo contents cache (`bazel/repo-cache/contents` on the build volume)
  keeps one extracted copy of each repository that a build fetched. builds
  passes `--repo_contents_cache_gc_max_age=3d` to every Bazel command, so a
  server that idles collects the entries that no build used for 3 days. A busy
  shared server rarely idles, so the floor also deletes the cache's entries, the
  longest unused first: an entry's last use is the modification time of its
  recorded-inputs file, which Bazel touches each time a build uses the entry.
  The floor deletes the recorded-inputs file first and then the entry's folder,
  and deletes none while a Bazel invocation of builds runs on the host.
- Each host's cleanup service runs a cleanup every 6 hours, at the same times of
  day (0:00, 6:00, 12:00 and 18:00), and whenever a builds command asks for one.
  An install that loads the service again moves none of those times. A Mac that
  slept through one runs the cleanup when it wakes, and a Mac that was shut down
  through one runs the next.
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
  something wrote in the last 30 minutes stays, and so does every entry while a
  Bazel invocation of builds runs on the host, since a build may read in a later
  step what an earlier step fetched.
- The review texts and the web pictures each stay under their cap as they grow,
  with no cleanup: before a writer puts a unit in the store, it deletes the
  store's least recently used units until the store and the new unit fit, and
  puts the unit in place, in one operation that no other add of the store runs
  beside. A review run whose text a command reads stays while that happens, and
  the next least recently used goes instead. A web picture stays only until
  newer ones fill the cap: the agent that asked for it reads it by its path
  later, and builds cannot tell when. A unit larger than the cap is not kept.
- The shots runs and pictures of each repo keep their cap in the cleanup, which
  deletes their least recently used runs and board pictures while the repo's
  folder is over its cap. A take reads earlier runs, such as its base's, by path
  while it holds the folder's lock shared, so a run is safe to delete only while
  no take holds that lock.
- Besides the floor's deletions, the cleanup deletes, whatever the volume's free
  space, only what nothing references and what no later build reads:
  - what nothing references: cargo's git checkouts that no `Cargo.lock` pins,
    and what a writer left half made;
  - the Bazel output bases of checkouts that are gone and of free side and job
    worktrees, never those of a main checkout or of a worktree builds did not
    make. A worktree is free when it has no claim, no agent or job runs in it,
    no item runs in it or keeps it, and it holds no change, scratch board or
    commit that origin/main lacks. The cleanup stops an output base's Bazel
    server before it deletes the output base, and keeps the output base while a
    build or a Bazel client runs in its checkout. NativeLink's store keeps what
    those builds made, so a later build in the worktree downloads it again.
    Bazel's repository cache, apart from the floor's deletions above, and
    NativeLink's stores stay. `builds status` shows each output base under its
    worktree, and any other with its checkout;
  - what no later build reads: the temporary folders of tests and Swift tools
    older than a day, the scratch entries of ended Claude Code sessions, the
    lock files that no run took for a day, and the shots runs and pictures,
    review texts and web pictures over their caps (above).
- Disk is never a question for the person: under the floor, the coordinator
  starts no new work until builds frees room.

## Installing

- A landing in agent-instructions installs builds from the main checkout's
  committed HEAD, on this Mac and every host. The installed builds builds it
  with `builds bazel`. On a Mac with no builds, which has no NativeLink service
  yet, bazelisk builds it on that Mac alone.
- An agent that runs `install.sh` to retry a failed install passes the
  acknowledgement check as a landing's run does: the script marks the builds
  commands it runs, as `builds land` marks those it runs.
- `builds version` prints a hash of the sources the program is built from, the
  same whether cargo or Bazel built it.
- The tests of builds run through `builds bazel test`, each test in a process of
  its own, in a sandbox that refuses a write outside its temporary folder. Each
  test target of builds asks NativeLink for one core, so its processes run one
  at a time. The unit tests run in 16 shards, each its own one-core action.
- A test of builds that runs a script of the dashboard's page runs it in a
  `node` that Bazel downloads and gives the test, never in one on the machine's
  PATH.
- The cleanup service that the service manager runs runs a copy of builds in a
  folder named for builds' version:
  `~/.local/lib/builds-services/cleanup/<builds' version>/builds`. An install
  writes each copy once and never writes over it, because launchd keeps a code
  requirement for a job's program, which goes stale when the program's file is
  replaced and then keeps the job from starting. An install loads the service
  again when its job's file changed, which happens when the copy's folder
  changes, when the manager has not loaded it, or when the manager's loaded job
  runs another program than the file names, as after an install that wrote the
  file and failed before it loaded the job. It removes the copies of the
  service's other folders only once the job runs the new one, so a failed
  install leaves the loaded job able to start.
- Each command of launchctl that builds runs ends after 30 seconds: builds stops
  it and fails, because launchctl never returns from a `kickstart` of a job
  whose program launchd cannot spawn. When launchd cannot start the cleanup
  service's job (its state is `spawn failed`, or its last exit code is 78) or
  runs another program than the job's file names, `builds fix` loads the job
  again from its file and logs it, or, while a cleanup runs or an install loads
  the job, logs that it did not. Either way it fails its run after the other
  fixes, so the dashboard shows what was wrong until the next run succeeds.
- On every Mac, `builds install` and `builds host setup-here`, which install
  runs on each host, unload and delete each launchd job that builds ran before
  the build system took over its builds, when the job's file exists: the jobs of
  the token pool (local.builds-token-pool), of the sccache servers
  (local.sccache-server and local.sccache-server-local) and of the shared
  compile cache's WebDAV server (local.sccache-shared). The install fails and
  keeps a job's file when launchctl cannot say whether launchd runs the job,
  such as over ssh with no login session, or when launchd still lists the job
  after the unload.
- `builds install` installs this Mac's NativeLink jobs, and `builds host setup`
  a host's: the server on the Mac that the record names, and on every Mac a
  relay and the workers. On the server's Mac they also install the AWS CLI for
  the user and write the job of the cloud boxes (`builds cloud-worker run`), and
  on every other Mac they remove that job. An install on a Mac that does not run
  the server removes the server's config and stores there. launchd runs each
  NativeLink job as an interactive process, with an app's scheduling, so the
  worker's actions run on every core: a standard job's processes run at a lower
  class, which macOS keeps on the efficiency cores. The NativeLink binary goes
  in a folder of its release,
  `~/.local/lib/builds-services/nativelink-release/<release>/`, so its path
  changes only with the release: macOS's Developer Tools grant and its malware
  scans know the binary by its path. The scripts go in one folder,
  `~/.local/lib/builds-services/nativelink/<release>-<the scripts' hash>/`,
  whose `nativelink` links to the release's binary. An install writes each
  folder once and never writes over it. Each job runs Apple's bash on the
  scripts through a link beside the folders, which names the folder of the
  installed builds, so a job's file never changes with the folder. An install
  restarts a job only when its job file, its config, the files of the folder
  that its process runs (the release and run.sh for the server; run.sh and the
  relay script for a relay; the release, run.sh and the action's entry script
  for a worker) or, for a worker, the Mac's installed Xcodes changed, and an
  install that changes none of them reloads nothing. A change to the worker's
  scripts drains and restarts the workers alone, so the server and the actions
  it tracks keep running. An install removes each other folder once no job runs
  from it.
- An install never stops a worker that runs an action. It tells the worker to
  take no new action, says that it waits for the worker's running actions, and
  loads the new worker once they end; no other worker starts on that Mac
  meanwhile. Once the Mac's jobs run and its server or relay accepts connections
  on the client port, the install writes the client settings, the `.bazelrc`
  lines of the `remote` config, to /Volumes/Builds/nativelink/READY on that Mac.
- `builds simulator devices <count>` gives each Mac's worker its new simulator
  count in the same way.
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
  Its waiter waits for the reviews and landings that would write the lists with
  the earlier version, and those that start meanwhile wait for the install. A
  later install that moves a store or the state replaces the earlier one, and
  its waiter runs once the earlier waiter ends. When the waiter fails,
  `builds land` says so until an install succeeds.
- One format stamp covers the state that builds processes write for each other:
  the hosts file and every other file a running builds reads that another builds
  process writes. Each process that reads that state holds a use of the install
  gate for its whole life. When an install changes the format, its waiter also
  waits for each use of the state. A process that waited for an install runs the
  installed builds in its place, since it did nothing yet; a process that finds
  the state in another format with no install to wait for fails and says to run
  the command again. The diagnostics `builds fix`, `status` and `du` hold no
  use, so they can show what an install waits for, and they fail on a state in
  another format. An install moves each host to the format too:
  `builds host setup-here`, which install runs on a host, stamps the host's
  state with the program's format before it reads any state, so a host whose
  state has the earlier format takes the new builds.
