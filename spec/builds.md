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

## Worktrees and claims

- builds hands an agent a side worktree with a fresh branch from origin/main,
  and claims it for the agent so no other session takes it. Two agents never get
  the same worktree.
- In a claimed side worktree, builds refuses an agent's app build, cargo,
  review, land, checks and item commands on any branch but the branch of the
  item that runs there.
- Work that origin/main lacks never disappears by accident: builds refuses to
  release, retire or hand out a worktree that has commits or files that no
  landing and no item keeps. The coordinator throws such work away only with
  `builds discard` or `builds item drop`, with a reason that builds records in
  the decision log.
- A local branch with unlanded commits that no worktree checks out and no item
  names shows in `builds health` as work left behind.
- builds removes side worktrees that are free, and adds one when none is.

## The lists

- Each project has a decision stack (what waits on the person), a work queue
  (what agents can do), a backlog (work that waits until the person starts it),
  a decision log, and the design changes. builds keeps them outside every repo,
  and only builds commands change them.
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
  person's word, and the dashboard's Start button is the person's own start.
- A work item waits on a question, an item (of its own or another project), a
  design change or a condition. A condition names the agent, the coordinator or
  CI as the one who ends it, never the person: work that waits on the person
  waits on a your-step question.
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
- The agent runs the model of its item's tier: the strongest model for work that
  coordinates, plans or writes a spec, and the implementation model for the
  rest. `builds health` lists an agent that runs another model.
- When an agent's process ends with its items still running, builds stops the
  items and keeps their worktrees and branches for the next agent.
- builds refuses to resume an agent past 550k tokens of context: a fresh agent
  continues from its handoff file.
- Each project has one judge, which builds starts when findings wait and no
  judge answers, and resumes for each message.

## Builds

- Every cargo command runs through `builds cargo`. Tests, lints and checks run
  on the host where they finish first, which may be another Mac or a Linux host,
  with the same output and exit status as on this Mac. A command that needs this
  Mac stays here.
- builds installs the Rust toolchain a checkout pins before cargo runs on any
  host.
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
- App builds run in app checkouts that builds hands to no agent. builds adds app
  checkouts while builds wait and removes the ones it added once nothing uses
  them. Each agent keeps one app checkout per lane, so its later builds are
  incremental and wait in no queue.
- Nobody edits in an app checkout. A build of a dirty app checkout fails, and so
  does a build whose steps change a file of the commit it builds.
- A test or step that runs past the time the repo's `.app-build` gives it fails
  the build. A wait of 3 seconds or more inside a test shows as a stall, even
  when the test passes.
- A build may run tests that open windows on this Mac, where they show on the
  person's screen (decision #485 of project builds).
- While a host cannot run a step (its screen is locked, a system dialog covers
  the apps, its memory runs short, or Chrome cannot start), builds holds the
  step and says why. For a system dialog, builds also notifies the person on
  this Mac every 5 minutes and puts a your-step question first on the stack,
  which closes when the dialog ends.
- A shots run of a branch compares the app's shots with the boards and fails
  only on the pairs the branch makes worse than its merge base with origin/main.
  A scene the branch adds lists its findings without failing.
- No agent draws a board or takes a shot itself: it asks builds for the picture
  with `builds shots picture`.
- `builds land` refuses a branch that changes an app until a passing app build
  of the branch's own files covers each lane it changes, with every shots prefix
  the branch's app builds ran, unless someone recorded why the branch drops a
  prefix.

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
- A review checks code and whether text is accurate, never word choice, grammar
  or style. The person reviews copy by hand.
- A review reads design files only under the rules about how a screen, board or
  component looks (decision #364), and capture files only under the rules about
  shots (decision #397).
- A change that only moves or renames code, regenerates files or applies a
  codemod lands with no reviewer once its agent names the check that covers it,
  while its net change stays the same.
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
  change no app build covers, and design files with no approved design change.
- Land runs the whole-tree checks and the compile check on the result, and
  pushes nothing when one fails. When origin/main moves meanwhile, land fetches
  and tries again.
- After the push, land closes the items it names, releases the worktree when
  nothing is left to land, and fast-forwards the main checkout.

## Design changes

- The design session records each design change it draws and approves it itself
  (decision #1422 in project bae). A change the person asked to see first waits
  for the person's approval on its review page.
- A design change waits for its rules review before it reaches the person.
- Recording refuses a change whose boards draw a component state that no row of
  the component's preview shows (decision #391).
- A board edit for a change the person decided names that decision, which is its
  approval.
- `builds land` squashes the consecutive commits of a design change that are all
  design files into one commit with the change's title (decision 292).
- Nothing publishes the designs to claude.ai until the person asks.

## Health and the dashboard

- The coordinator's job at a health check is to keep work moving.
  `builds health` gives it four views, each short and in a fixed layout that
  reads whole, in this order:
  1. Far from usual: every measure of the views below that is far from its usual
     value, one line each, with the measure beside its usual value.
  2. Now: each running item with its agent (running or ended, and its context
     against the handoff size), its worktree's time since the last write and the
     last commit, its commits waiting, its card's state and how long it has been
     in it, and its age; each app lane's builds running and waiting with each
     wait and run time; the findings and disputes that wait for the judge and
     the oldest; the questions that wait on the person and the oldest; each
     host's reserved and total cores and its memory pressure.
  3. Since the last check: what changed since the same caller's last run (the
     last hour for a caller with none): items landed, landings that failed and
     where, reviews run and findings raised, confirmed and dropped, app builds
     and test runs that finished and failed, agents started and ended, agents
     that ended without landing, and items added and stopped.
  4. Rates: this hour and today against the same hours of the last days: items
     landed, the time from start to landing, review turnaround and rounds, the
     share of findings confirmed, app builds and their failure rate and queue
     wait, test and hook failure rates, the share of in-flight time spent in
     each card state, and the load on each host's cores.
- Every usual value is the median of the last 14 days of what builds already
  records (the lists' runs and landings, the card states, the commit hook runs,
  the app builds, the reviews, the host samples). A measure is far from its
  usual value by its own norms, never by a cause someone named, and
  `builds health` marks it.
- After the views, `builds health` lists what else is stuck or needs acting on:
  work that has not moved for 30 minutes, disk under the floor, junk shells,
  unlanded work no one holds, findings that wait for a judge. It lists no cause
  that an outcome measure already shows, such as a host under its load band.
  Before it prints, it makes each fix that needs no judgment, such as releasing
  claims nothing holds, and writes what each fix did to its log, never to the
  report.
- At each check the coordinator reads the four views, takes every line far from
  usual and anything else that a person who must keep work moving would question
  (a wait longer than the work it waits for, a worktree with no write for hours,
  a branch with many commits and no landing, a lane with many builds waiting),
  finds the cause from the whole picture, and acts on it in the same turn: it
  starts work, unblocks it, batches it, resumes an agent, stops one, or adds
  capacity. An explanation of why something waits is not an action.
- The dashboard draws the same views from the same health reading as
  `builds health`.
- The dashboard, at http://127.0.0.1:7787/, shows the hosts' load and disk, each
  repo's lanes and worktrees, and the lists. Its buttons that change state work
  only from this Mac.

## Disk

- builds keeps the build volume above a free-space floor of 30 GiB by deleting
  idle build folders and caches, never the main checkout's builds. Under the
  hard floor of 10 GiB, builds refuses to start a build rather than let it run
  out of space halfway.
- Disk is never a question for the person: under the floor, the coordinator
  starts no new work until builds frees room.

## Installing

- A landing in agent-instructions installs builds from the main checkout's
  committed HEAD, on this Mac and every host.
- An install waits for the hook runs, reviews and landings that would write the
  lists with the earlier version, and those that start meanwhile wait for the
  install.
