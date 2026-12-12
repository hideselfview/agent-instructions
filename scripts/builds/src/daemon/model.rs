//! The daemon's live picture of every worktree of every project's repos, kept
//! current from events: the checkouts' own (git state, claims, worktrees
//! added and removed), the commands' word of a Bazel output base they wrote,
//! the lists' (the projects' repos), and, while a page watches, the processes'. Each part
//! is read again only when something it depends on changed, and every change
//! moves `version`, which the page's streams wait on.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use crate::clock::Moment;

use serde::{Deserialize, Serialize};

use super::cards::{CardState, ItemWait, KeptCard, ReviewWait, RunningItem};
use super::fsevents::{Stream, flags};
use super::lists::{Feed, compose, running_worktrees};
use super::runs::Runs;
use crate::checkout::{Checkout, parallel_map, project_checkouts};
use crate::claim::Claim;
use crate::claude_sessions::Running;
use crate::fail::Context;
use crate::health::{Claimed, Health, Machine, Unclaimed, assess, places_of, sample};
use crate::lists::design_paths::Globs;
use crate::lists::view::ClaimFacts;
use crate::places::{DiskSpace, Places, Rules};
use crate::procs::Place;
use crate::side_git::SideGit;
use crate::tool::volume_space;
use crate::usage::measure_many;

/// Changes wait this long for more before they are read: agents write
/// files in bursts.
pub(super) const SETTLE: Duration = Duration::from_millis(300);
/// How often the processes are read while a page watches: as often as the
/// hosts are asked, since a reading costs the dashboard most of its CPU.
const SAMPLE_EVERY: Duration = HOSTS_EVERY;
/// How often the processes are read while no page watches, for the commands
/// that ask for health.
const IDLE_SAMPLE_EVERY: Duration = Duration::from_secs(10);
/// How often the hosts are asked while a page watches, and while none does.
const HOSTS_EVERY: Duration = Duration::from_secs(5);
const IDLE_HOSTS_EVERY: Duration = Duration::from_secs(60);
/// How long a host's load samples are kept for the page's line, seconds.
const HOST_LOAD_SECONDS: i64 = 600;
/// Load samples kept for the page's line: ten minutes at SAMPLE_EVERY.
const LOAD_KEPT: usize = (600 / SAMPLE_EVERY.as_secs()) as usize;

/// What needs reading again.
#[derive(Default)]
struct Dirty {
    layout: bool,
    /// Checkout tops whose Bazel output base was written or removed.
    sizes: HashSet<PathBuf>,
    /// Checkout tops whose own git dir or claim changed, or whose
    /// changes the daemon lost: git is asked everything about them again.
    git: HashSet<PathBuf>,
    /// Checkout tops whose repo's refs changed (the common git dir's refs
    /// or its own files): git is asked the branch and the commits, never
    /// the uncommitted files.
    refs: HashSet<PathBuf>,
    /// Side checkout tops where only files of the working tree changed: git
    /// is asked for the uncommitted files alone.
    tree: HashSet<PathBuf>,
}

impl Dirty {
    fn any(&self) -> bool {
        self.layout
            || !self.sizes.is_empty()
            || !self.git.is_empty()
            || !self.refs.is_empty()
            || !self.tree.is_empty()
    }
}

/// The part of a side worktree's facts that a change makes git read again.
enum Part {
    /// The uncommitted files.
    Files,
    /// The branch and the commits, read from refs.
    Refs,
}

impl Dirty {
    /// Marks what a change under <paths> can change in each of <checkouts>.
    /// A worktree's own git dir marks its git facts, and its files mark its
    /// tree. In the repo's common git dir, which every worktree shares, refs/
    /// and the folder itself mark the repo's checkouts, and only their branch
    /// and commits; a worktree added or removed marks the layout, which
    /// worktrees/ shows. The stream reports the folder a file changed in, not
    /// the file, so a change to HEAD, packed-refs, FETCH_HEAD, ORIG_HEAD or a
    /// lock file there arrives as the folder, and logs/ and objects/ mark
    /// nothing.
    fn mark_changed(&mut self, checkouts: &[Checkout], paths: &[PathBuf]) {
        for path in paths {
            for checkout in checkouts {
                let common = checkout.main.join(".git");
                let worktrees = common.join("worktrees");
                let in_tree = path.starts_with(&checkout.top) && !path.starts_with(&common);
                let in_own_git = !checkout.is_main() && path.starts_with(&checkout.git_dir);
                let in_refs = path.starts_with(common.join("refs")) || *path == common;
                // A git dir in worktrees/ that is no listed checkout's is a
                // new worktree's.
                if *path == worktrees
                    || path.starts_with(&worktrees)
                        && !checkouts
                            .iter()
                            .any(|c| !c.is_main() && path.starts_with(&c.git_dir))
                    || in_tree && !checkout.top.is_dir()
                {
                    self.layout = true;
                }
                // Main's own working tree is the person's: only its branch
                // shows, which moves in the common git dir.
                if in_own_git {
                    self.git.insert(checkout.top.clone());
                } else if in_refs {
                    self.refs.insert(checkout.top.clone());
                } else if in_tree && !checkout.is_main() {
                    self.tree.insert(checkout.top.clone());
                }
            }
        }
    }
}

/// What a checkout's build folder and git say.
#[derive(Clone, Default)]
struct Facts {
    claim: Option<Claim>,
    branch: Option<String>,
    git: Option<SideGit>,
    /// None until the checkout has a Bazel output base.
    build_folder: Option<BuildFolder>,
}

/// A checkout's Bazel output base, as the page shows it.
#[derive(Clone, Serialize, Deserialize)]
pub struct BuildFolder {
    pub path: String,
    pub size: FolderSize,
}

/// What the last measurement of a build folder found. The daemon measures
/// apart from reading git, and a measurement of the same folder again keeps
/// this until it ends.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FolderSize {
    /// No measurement has ended, so a page shows the size as not known yet,
    /// not as nothing.
    NotMeasured,
    Kib(u64),
    /// Why the folder could not be measured.
    Failed(String),
}

/// The output bases that wait to be measured, first come first, each once.
#[derive(Default)]
struct Unmeasured {
    waiting: Mutex<VecDeque<PathBuf>>,
    added: Condvar,
}

impl Unmeasured {
    fn add(&self, paths: impl IntoIterator<Item = PathBuf>) {
        let mut waiting = self.waiting.lock().expect("no panic holding it");
        for path in paths {
            if !waiting.contains(&path) {
                waiting.push_back(path);
            }
        }
        self.added.notify_all();
    }

    /// Takes the first, waiting while none waits.
    fn next(&self) -> PathBuf {
        let mut waiting = self.waiting.lock().expect("no panic holding it");
        loop {
            if let Some(path) = waiting.pop_front() {
                return path;
            }
            waiting = self.added.wait(waiting).expect("no panic holding it");
        }
    }
}

/// Sets the build folder that <facts> gives each checkout of <tops>, its
/// output base among <outputs>, keeping the size of one that is the same
/// folder as before, and returns those output bases.
fn list_build_folders<'a>(
    facts: &mut HashMap<PathBuf, Facts>,
    tops: impl IntoIterator<Item = &'a PathBuf>,
    outputs: &HashMap<PathBuf, PathBuf>,
) -> Vec<PathBuf> {
    let mut listed = Vec::new();
    for top in tops {
        let facts = facts.entry(top.clone()).or_default();
        let before = facts.build_folder.take();
        facts.build_folder = outputs.get(top).map(|base| {
            let path = base.display().to_string();
            let size = before
                .filter(|before| before.path == path)
                .map_or(FolderSize::NotMeasured, |before| before.size);
            listed.push(base.clone());
            BuildFolder { path, size }
        });
    }
    listed
}

/// Sets <size> on each build folder of <facts> that is <base>.
fn record_size(facts: &mut HashMap<PathBuf, Facts>, base: &Path, size: &FolderSize) {
    let path = base.display().to_string();
    for facts in facts.values_mut() {
        if let Some(folder) = &mut facts.build_folder
            && folder.path == path
        {
            folder.size = size.clone();
        }
    }
}

/// What the daemon learned the last time it listed the processes: what they
/// do, and the list of places that each build's place index points into. Each time the daemon works out health from it,
/// the daemon reads every claim from its file at that moment.
#[derive(Clone)]
struct Sample {
    machine: Machine,
    places: Vec<Place>,
}

#[derive(Default)]
struct State {
    page: PageRead,
    /// Each build process's CPU time at the last reading, and when it was
    /// read; None for a process whose CPU time builds cannot read.
    cpu: HashMap<i32, Option<(f64, Moment)>>,
    /// Each host's 1-minute load over the last ten minutes, by host name.
    host_load: HashMap<String, VecDeque<(i64, f64)>>,
    /// Each host's pages swapped since boot at its latest readings, for the
    /// swapping rate of the last minute (`hosts::swap_rate`).
    host_swap: HashMap<String, VecDeque<(i64, u64)>>,
    /// What the daemon keeps of the cloud boxes from reading to reading.
    boxes: super::boxes::Boxes,
    /// What the daemon last read of each repo's branches, by the repo's main
    /// checkout; the daemon reads them again when any checkout of the repo
    /// changes.
    loose: HashMap<PathBuf, BranchReading>,
    /// The projects' repos when the lists were last read.
    repos: BTreeSet<String>,
}

impl State {
    /// What the daemon last learned of the processes: None before the first
    /// reading, and the reading's error when the last reading failed.
    fn last_sample(&self) -> crate::fail::Result<Option<&Sample>> {
        if let Some(error) = &self.page.sample_error {
            return Err(crate::fail::Fail::Message(format!(
                "the daemon could not read processes: {error}"
            )));
        }
        Ok(self.page.sample.as_ref())
    }
}

/// The last health judgment and, when it fails, the reading still on screen.
#[derive(Clone)]
enum HealthReading {
    Read(Arc<Health>),
    Failed {
        last: Option<Arc<Health>>,
        error: Arc<crate::fail::Fail>,
    },
}

impl HealthReading {
    fn last(&self) -> Option<&Arc<Health>> {
        match self {
            Self::Read(health) => Some(health),
            Self::Failed { last, .. } => last.as_ref(),
        }
    }

    fn failure(&self) -> Option<&crate::fail::Fail> {
        match self {
            Self::Read(_) => None,
            Self::Failed { error, .. } => Some(error),
        }
    }
}

/// What the daemon last read of a repo's branches.
enum BranchReading {
    /// The branches with commits waiting to land that no worktree checks
    /// out, and what the reading found of each branch tip, for the next
    /// reading to start from.
    Read(crate::unlanded::Judged, Vec<crate::unlanded::LooseBranch>),
    /// The reading failed, and the daemon noted why.
    Failed,
}

/// The readings health needs after releasing the model lock.
struct HealthInputs {
    checkouts: Vec<Checkout>,
    facts: HashMap<PathBuf, Facts>,
    loose: Vec<crate::unlanded::LooseBranch>,
}

impl HealthInputs {
    fn of(state: &State) -> Self {
        let mut inputs = Self {
            checkouts: state.page.checkouts.clone(),
            facts: state.page.facts.clone(),
            loose: Vec::new(),
        };
        for reading in state.loose.values() {
            match reading {
                BranchReading::Read(_, branches) => inputs.loose.extend(branches.iter().cloned()),
                BranchReading::Failed => {}
            }
        }
        inputs
    }
}

/// The readings the page joins with the lists and run records.
#[derive(Clone, Default)]
struct PageRead {
    /// Every worktree of every project's repos (checkout.rs
    /// `project_checkouts`).
    checkouts: Vec<Checkout>,
    facts: HashMap<PathBuf, Facts>,
    sample: Option<Sample>,
    sample_error: Option<Arc<crate::fail::Fail>>,
    cpu_percent: HashMap<i32, f64>,
    load: VecDeque<(i64, f64)>,
    health: Option<HealthReading>,
    /// The other hosts' load cards, empty before the first reading.
    hosts: Vec<super::hosts::HostPage>,
    /// The cloud boxes' rows, empty before the first reading.
    boxes: Vec<super::boxes::BoxRow>,
    /// What the NativeLink scheduler and the invocations' files said; None
    /// before the first reading.
    actions: Option<super::actions::Reading>,
    /// This Mac's memory, None before the first reading or while it fails.
    local_memory: Option<super::hosts::MemoryPage>,
    /// Each host's share of all its cores in use, in whole percent, from the
    /// host sampler's last round (host_sample.rs); a host that measured none
    /// has no entry.
    host_cpu: BTreeMap<String, u32>,
    /// The hosts whose simulator devices could not be kept to the person's
    /// count in the last round, each with what went wrong.
    upkeep_errors: Vec<(String, String)>,
    /// Why the last `builds fix` run failed (daemon/fixes.rs).
    fix_error: Option<String>,
    host_scan: Option<Arc<crate::health::Scanned>>,
}

impl PageRead {
    /// Each host's NativeLink slots, by host name, from the last answer of
    /// the scheduler's workers, or why the daemon has none.
    fn host_slots(&self) -> Result<BTreeMap<String, super::actions::Slots>, String> {
        let Some(reading) = &self.actions else {
            return Err("the dashboard has not read the scheduler yet".to_string());
        };
        reading
            .workers
            .as_ref()
            .map(|workers| super::actions::host_slots(workers))
            .map_err(Clone::clone)
    }
}

pub struct Model {
    pub places: Places,
    /// The programs the daemon runs on this Mac's OS and its hosts'
    /// (system.rs).
    pub system: crate::system::System,
    rules: Rules,
    state: Mutex<State>,
    changes: Arc<Revision>,
    dirty: Mutex<Dirty>,
    wake: Condvar,
    /// The output bases the measuring thread has yet to measure.
    unmeasured: Unmeasured,
    viewers: AtomicUsize,
    viewing: Condvar,
    viewing_lock: Mutex<()>,
    /// Held while a process reading runs, so `stop` waits for one in progress.
    sampling: Mutex<()>,
    /// The process reading ends at its next turn.
    stopped: AtomicBool,
    git_stream: Mutex<Option<(Vec<PathBuf>, Stream)>>,
    /// Follows the rules files the rules review reads, while it runs.
    rules_stream: Mutex<Option<Stream>>,
    lists: Arc<Feed>,
    review_queries: crate::review::verdicts::Queries,
    /// Git and verdict reads shared by the review worker and health.
    review_reads: crate::review::verdicts::Reads,
    /// The shots runs the component page starts (runs.rs).
    pub runs: Arc<Runs>,
    /// The lists JSON last built and what it was built from.
    served: Mutex<Option<(ServedKey, Arc<String>)>>,
}

/// The dashboard's stream revision and the signal that it advanced.
#[derive(Default)]
struct Revision {
    number: Mutex<u64>,
    changed: Condvar,
}

impl Revision {
    fn current(&self) -> u64 {
        *self.number.lock().expect("no panic holding it")
    }

    fn advance(&self) {
        *self.number.lock().expect("no panic holding it") += 1;
        self.changed.notify_all();
    }

    fn wait_after(&self, seen: u64) -> u64 {
        let number = self.number.lock().expect("no panic holding it");
        *self
            .changed
            .wait_while(number, |number| *number <= seen)
            .expect("no panic holding it")
    }
}

/// What the lists JSON is built from besides the clock's second: the read
/// of the stores, the day and each running item's claim facts.
/// What the lists JSON is built from: the stores' version, the local day,
/// the claim facts of each running worktree, and the Claude Code sessions
/// that run, None until the daemon has read the processes.
type ServedKey = (u64, String, Vec<ClaimFacts>, Option<Vec<Running>>);

pub(super) fn now_seconds() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("the clock is after 1970")
        .as_secs() as i64
}

impl Model {
    pub fn start(
        places: Places,
        system: crate::system::System,
        rules: Rules,
        runs: Arc<Runs>,
    ) -> crate::fail::Result<Arc<Model>> {
        let review_reads = crate::review::verdicts::Reads::with_root(
            crate::review::rules::installed_root(&places.home),
        );
        let model = Arc::new(Model {
            places: places.clone(),
            system,
            rules,
            state: Mutex::new(State::default()),
            changes: Arc::default(),
            dirty: Mutex::new(Dirty {
                layout: true,
                ..Dirty::default()
            }),
            wake: Condvar::new(),
            unmeasured: Unmeasured::default(),
            viewers: AtomicUsize::new(0),
            viewing: Condvar::new(),
            viewing_lock: Mutex::new(()),
            sampling: Mutex::new(()),
            stopped: AtomicBool::new(false),
            git_stream: Mutex::new(None),
            rules_stream: Mutex::new(None),
            review_queries: Default::default(),
            lists: Feed::start(places),
            review_reads,
            runs,
            served: Mutex::new(None),
        });
        let weak = Arc::downgrade(&model);
        let changes = model.changes.clone();
        model.lists.listen(Box::new(move |_stores_changed| {
            if let Some(model) = weak.upgrade() {
                model.follow_repos();
            }
            changes.advance();
        }));
        model.follow_repos();
        let changes = model.changes.clone();
        model.runs.listen(Box::new(move || changes.advance()));
        let reviews = model.clone();
        std::thread::Builder::new()
            .name("builds-reviews".into())
            .spawn(move || {
                let mut worker = reviews.review_queries.worker();
                let finished = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    worker.run(&reviews.review_reads, || reviews.publish());
                }));
                if let Err(panic) = finished {
                    worker.report_panic(panic);
                    reviews.publish();
                }
            })
            .context(|| "starting the rules review worker".to_string())?;
        model.follow_rules();
        let refresher = model.clone();
        std::thread::Builder::new()
            .name("builds-refresh".into())
            .spawn(move || refresher.refresh_loop())
            .expect("a thread starts");
        let measurer = model.clone();
        std::thread::Builder::new()
            .name("builds-measure".into())
            .spawn(move || measurer.measure_loop())
            .expect("a thread starts");
        let sampler = model.clone();
        std::thread::Builder::new()
            .name("builds-sample".into())
            .spawn(move || sampler.sample_loop())
            .expect("a thread starts");
        let hosts = model.clone();
        std::thread::Builder::new()
            .name("builds-hosts".into())
            .spawn(move || hosts.hosts_loop())
            .expect("a thread starts");
        let boxes = model.clone();
        std::thread::Builder::new()
            .name("builds-boxes".into())
            .spawn(move || boxes.boxes_loop())
            .expect("a thread starts");
        Ok(model)
    }

    fn mark(&self, change: impl FnOnce(&mut Dirty)) {
        let mut dirty = self.dirty.lock().expect("no panic holding it");
        change(&mut dirty);
        self.wake.notify_all();
    }

    /// Marks the layout when the lists name other repos than they did.
    fn follow_repos(&self) {
        let (_, snapshot) = self.lists.current();
        // A store that does not load names no repos, and the worktrees stay
        // as last listed until it loads again.
        let Ok(loaded) = snapshot.as_ref() else {
            return;
        };
        let mut repos = BTreeSet::new();
        for store in loaded {
            let Ok(lists) = &store.lists else { return };
            repos.extend(lists.repos.iter().cloned());
        }
        let mut state = self.state.lock().expect("no panic holding it");
        if state.repos != repos {
            state.repos = repos;
            drop(state);
            self.mark(|dirty| dirty.layout = true);
        }
    }

    /// A command wrote or removed the Bazel output bases of the checkouts at
    /// <tops>, whose sizes are read again.
    pub fn outputs_changed(&self, tops: &[PathBuf]) {
        self.mark(|dirty| dirty.sizes.extend(tops.iter().cloned()));
    }

    /// The stream following the checkouts lost events: the worktrees, and
    /// every checkout's git state and claim, may have changed.
    fn checkouts_lost(&self) {
        let checkouts = self
            .state
            .lock()
            .expect("no panic holding it")
            .page
            .checkouts
            .clone();
        self.mark(|dirty| {
            dirty.layout = true;
            dirty.git.extend(checkouts.into_iter().map(|c| c.top));
        });
    }

    /// The checkouts' own folders changed under <paths>.
    fn checkouts_changed(&self, paths: &[PathBuf]) {
        let checkouts = self
            .state
            .lock()
            .expect("no panic holding it")
            .page
            .checkouts
            .clone();
        self.mark(|dirty| dirty.mark_changed(&checkouts, paths));
    }

    /// Follows the rules files the rules review reads: after each change
    /// under them, the cards' review standing reads the rules again. Started
    /// before any page asks for a card, so no change goes unseen.
    fn follow_rules(self: &Arc<Self>) {
        // FSEvents follows the folder a link names, not the link.
        let [rules, projects] = self
            .review_reads
            .rules_folders()
            .map(|folder| match std::fs::canonicalize(&folder) {
                Ok(real) => real,
                Err(error) => {
                    crate::output::note(format!(
                        "following the rules folder {} as named, since its real path can't be read: {error}; the cards read the rules again only when FSEvents reports a change there",
                        folder.display()
                    ));
                    folder
                }
            });
        let weak = Arc::downgrade(self);
        let started = Stream::start(
            &[&rules, &projects],
            &[],
            0.2,
            Box::new(move |_| {
                if let Some(model) = weak.upgrade() {
                    model.review_reads.rules_changed();
                    model.publish();
                }
            }),
        );
        *self.rules_stream.lock().expect("no panic holding it") = Some(started);
    }

    /// Follows the folders holding every checkout, restarting the stream
    /// when that set changes.
    fn follow_checkouts(self: &Arc<Self>, checkouts: &[Checkout]) {
        let mut folders: Vec<PathBuf> = Vec::new();
        for checkout in checkouts {
            let folder = if checkout.is_main() {
                checkout.top.clone()
            } else {
                checkout.top.parent().unwrap_or(&checkout.top).to_path_buf()
            };
            if !folders.contains(&folder) {
                folders.push(folder);
            }
            if !folders.contains(&checkout.main) {
                folders.push(checkout.main.clone());
            }
        }
        folders.sort();
        let mut stream = self.git_stream.lock().expect("no panic holding it");
        if stream
            .as_ref()
            .is_some_and(|(watched, _)| *watched == folders)
        {
            return;
        }
        let weak = Arc::downgrade(self);
        let refs: Vec<&Path> = folders.iter().map(PathBuf::as_path).collect();
        let started = Stream::start(
            &refs,
            &[],
            0.2,
            Box::new(move |events| {
                if let Some(model) = weak.upgrade() {
                    // FSEvents drops events when its daemon falls behind;
                    // what changed is then unknown, so every checkout is read
                    // again.
                    if events.iter().any(|e| {
                        e.flags
                            & (flags::USER_DROPPED
                                | flags::KERNEL_DROPPED
                                | flags::MUST_SCAN_SUBDIRS
                                | flags::EVENT_IDS_WRAPPED)
                            != 0
                    }) {
                        model.checkouts_lost();
                    }
                    let paths: Vec<PathBuf> = events.into_iter().map(|e| e.path).collect();
                    model.checkouts_changed(&paths);
                }
            }),
        );
        *stream = Some((folders, started));
    }

    fn refresh_loop(self: Arc<Self>) {
        loop {
            {
                let mut dirty = self.dirty.lock().expect("no panic holding it");
                while !dirty.any() {
                    dirty = self.wake.wait(dirty).expect("no panic holding it");
                }
            }
            // Debouncing: let a burst of writes finish.
            std::thread::sleep(SETTLE);
            let taken = std::mem::take(&mut *self.dirty.lock().expect("no panic holding it"));
            if let Err(error) = self.refresh(taken) {
                crate::output::note(format!("reading the checkouts: {}", error.text()));
            }
        }
    }

    fn refresh(self: &Arc<Self>, mut dirty: Dirty) -> crate::fail::Result<()> {
        if dirty.layout {
            let checkouts = project_checkouts(&self.places)?;
            self.follow_checkouts(&checkouts);
            let mut state = self.state.lock().expect("no panic holding it");
            let known: HashSet<&PathBuf> = checkouts.iter().map(|c| &c.top).collect();
            state.page.facts.retain(|top, _| known.contains(top));
            for checkout in &checkouts {
                if !state.page.facts.contains_key(&checkout.top) {
                    dirty.git.insert(checkout.top.clone());
                    dirty.sizes.insert(checkout.top.clone());
                }
            }
            state.page.checkouts = checkouts;
        }
        let checkouts = self
            .state
            .lock()
            .expect("no panic holding it")
            .page
            .checkouts
            .clone();
        // Git and claims.
        let tops: Vec<&Checkout> = checkouts
            .iter()
            .filter(|c| {
                dirty.git.contains(&c.top)
                    || dirty.refs.contains(&c.top)
                    || dirty.tree.contains(&c.top)
            })
            .collect();
        // A checkout whose files alone changed, or whose repo's refs alone
        // changed, needs only part of its facts read again. A main checkout
        // has no uncommitted files to skip, and a side worktree whose files
        // and refs both changed needs everything.
        let part_of = |c: &crate::checkout::Checkout| {
            let refs = dirty.refs.contains(&c.top);
            let tree = dirty.tree.contains(&c.top);
            if dirty.git.contains(&c.top) || c.is_main() || (refs && tree) {
                None
            } else if refs {
                Some(Part::Refs)
            } else {
                Some(Part::Files)
            }
        };
        // What the daemon read of a worktree that needs only a part again.
        let before: HashMap<PathBuf, (Option<String>, Option<SideGit>)> = {
            let state = self.state.lock().expect("no panic holding it");
            tops.iter()
                .filter(|c| part_of(c).is_some())
                .filter_map(|c| {
                    let facts = state.page.facts.get(&c.top)?;
                    Some((c.top.clone(), (facts.branch.clone(), facts.git.clone())))
                })
                .collect()
        };
        let read = parallel_map(&tops, |checkout| {
            let claim = if checkout.is_main() {
                Ok(None)
            } else {
                Claim::read(&checkout.claim_file())
            };
            let (branch, git) = match (part_of(checkout), before.get(&checkout.top)) {
                (Some(Part::Files), Some((branch, Some(SideGit::Side(Ok(read)))))) => (
                    Ok(branch.clone()),
                    Some(SideGit::Side(crate::side_git::read_files(
                        &checkout.top,
                        read.clone(),
                    ))),
                ),
                (Some(Part::Refs), Some((_, Some(SideGit::Side(Ok(read)))))) => (
                    checkout.branch(),
                    Some(SideGit::Side(crate::side_git::read_refs(
                        &checkout.top,
                        read.uncommitted,
                        read.last_write,
                    ))),
                ),
                _ => (
                    checkout.branch(),
                    Some(if checkout.is_main() {
                        SideGit::Main(crate::side_git::read_head(&checkout.top))
                    } else {
                        SideGit::Side(crate::side_git::read(&checkout.top))
                    }),
                ),
            };
            (checkout.top.clone(), claim, branch, git)
        });
        {
            let mut state = self.state.lock().expect("no panic holding it");
            for (top, claim, branch, git) in read {
                let facts = state.page.facts.entry(top).or_default();
                facts.claim = claim?;
                facts.branch = branch?;
                facts.git = git;
            }
        }
        // The daemon reads each repo's branches again when any checkout of
        // the repo changed, since branches live in the repo's shared git
        // folder and the file events of every checkout include it. A repo
        // whose main checkout is gone has no branches to list.
        let live = crate::health::mains_of(&checkouts);
        {
            let mut state = self.state.lock().expect("no panic holding it");
            state.loose.retain(|main, _| live.contains(main));
        }
        let mains: Vec<PathBuf> = live
            .into_iter()
            .filter(|main| {
                checkouts.iter().any(|other| {
                    other.main == *main
                        && (dirty.git.contains(&other.top) || dirty.refs.contains(&other.top))
                })
            })
            .collect();
        for main in mains {
            let mut judged = match self
                .state
                .lock()
                .expect("no panic holding it")
                .loose
                .remove(&main)
            {
                Some(BranchReading::Read(judged, _)) => judged,
                Some(BranchReading::Failed) | None => Default::default(),
            };
            let reading = match crate::unlanded::loose_branches(&main, &mut judged) {
                Ok(loose) => BranchReading::Read(judged, loose),
                Err(error) => {
                    crate::output::note(format!(
                        "could not read the branches of {}: {}",
                        main.display(),
                        error.text()
                    ));
                    BranchReading::Failed
                }
            };
            self.state
                .lock()
                .expect("no panic holding it")
                .loose
                .insert(main, reading);
        }
        // The measuring thread reads the sizes of the output bases written
        // since the daemon last measured them, so that no walk of a folder
        // delays reading git.
        if !dirty.sizes.is_empty() {
            let outputs = crate::bazel_outputs::by_checkout(&self.places)?;
            let sized = checkouts
                .iter()
                .map(|checkout| &checkout.top)
                .filter(|top| dirty.sizes.contains(*top));
            let written = {
                let mut state = self.state.lock().expect("no panic holding it");
                list_build_folders(&mut state.page.facts, sized, &outputs)
            };
            self.unmeasured.add(written);
        }
        self.publish();
        Ok(())
    }

    fn publish(&self) {
        self.changes.advance();
    }

    /// Measures the output bases that wait, one at a time, and publishes
    /// each size, or why there is none, as it knows it.
    fn measure_loop(self: Arc<Self>) {
        if let Err(error) = crate::usage::run_in_background() {
            crate::output::note(format!(
                "the dashboard measures folders at the normal priority: {error}"
            ));
        }
        loop {
            let path = self.unmeasured.next();
            let size = match measure_many(std::slice::from_ref(&path)) {
                Ok(measured) => FolderSize::Kib(measured[0].kib),
                Err(error) => {
                    let why = error.text();
                    crate::output::note(format!("could not measure {}: {why}", path.display()));
                    FolderSize::Failed(why)
                }
            };
            let mut state = self.state.lock().expect("no panic holding it");
            record_size(&mut state.page.facts, &path, &size);
            drop(state);
            self.publish();
        }
    }

    /// A page started or stopped watching.
    pub fn watch(&self, watching: bool) {
        if watching {
            self.viewers.fetch_add(1, Ordering::SeqCst);
        } else {
            self.viewers.fetch_sub(1, Ordering::SeqCst);
        }
        let _guard = self.viewing_lock.lock().expect("no panic holding it");
        self.viewing.notify_all();
    }

    /// Reads the processes from the start, never inside an answer: a reading
    /// takes seconds on a loaded machine, longer than a command waits for the
    /// daemon. Pages watching make it faster.
    fn sample_loop(self: Arc<Self>) {
        loop {
            let reading = self.sampling.lock().expect("no panic holding it");
            if self.stopped.load(Ordering::SeqCst) {
                return;
            }
            let read = self.sample_now();
            drop(reading);
            if let Err(error) = read {
                crate::output::note(format!("reading health: {error}"));
            }
            // Pacing: the processes are read at a rate, not on an event. A
            // page that starts watching ends the wait.
            let pace = if self.viewers.load(Ordering::SeqCst) > 0 {
                SAMPLE_EVERY
            } else {
                IDLE_SAMPLE_EVERY
            };
            let guard = self.viewing_lock.lock().expect("no panic holding it");
            let _ = self.viewing.wait_timeout(guard, pace);
        }
    }

    /// Ends the process reading, after one in progress. A test calls it before
    /// it removes its scratch folder, which a reading writes into.
    #[cfg(test)]
    pub fn stop_sampling(&self) {
        self.stopped.store(true, Ordering::SeqCst);
        self.review_queries.stop();
        let _guard = self.viewing_lock.lock().expect("no panic holding it");
        self.viewing.notify_all();
        drop(_guard);
        drop(self.sampling.lock().expect("no panic holding it"));
    }

    /// How the daemon reaches the agent sessions registered with builds.
    pub fn sessions(&self) -> crate::inbox::Sessions {
        crate::inbox::Sessions::of(&self.places, &self.system)
    }

    /// Asks the hosts for their load and busy processes on a thread of its
    /// own: an ssh round trip to a host that does not answer takes ten
    /// seconds, which no other reading waits for.
    /// Records how the last run of `builds fix` ended: <failure>
    /// says why it failed, None when it succeeded.
    pub fn record_fix_run(&self, failure: Option<String>) {
        let mut state = self.state.lock().expect("no panic holding it");
        if state.page.fix_error != failure {
            state.page.fix_error = failure;
            self.changes.advance();
        }
    }

    /// Keeps each host's CPU share from a round of the host sampler
    /// (host_sample.rs `start`) for the hosts table.
    pub fn host_samples(&self, samples: &[crate::host_sample::Sample]) {
        let cpu: BTreeMap<String, u32> = samples
            .iter()
            .filter_map(|sample| Some((sample.host.clone(), sample.cpu_used?)))
            .collect();
        let mut state = self.state.lock().expect("no panic holding it");
        if state.page.host_cpu != cpu {
            state.page.host_cpu = cpu;
            self.changes.advance();
        }
    }

    /// Tells each project's coordinator of the Bazel runs that stalled by
    /// <reading> (stall.rs). A run whose invocations, workers or queue could
    /// not be read is not judged on what is unread.
    fn tell_stalls(
        &self,
        watch: &mut crate::stall::Watch,
        reading: &super::actions::Reading,
        now_ms: u64,
    ) {
        let Ok((runs, _)) = &reading.invocations else {
            return;
        };
        let found = watch.read(
            now_ms,
            runs,
            reading.workers.as_deref().ok(),
            reading.queued.as_deref().ok(),
        );
        let sessions = self.sessions();
        for stall in found {
            match crate::stall::tell(&self.places, &sessions, &stall) {
                Ok(told) if told.done() => {
                    watch.told(&stall);
                    crate::output::note(format!(
                        "a Bazel run in {} stalled ({}): {}",
                        stall.run.checkout,
                        match told {
                            crate::stall::Told::Coordinator(crate::coordinator::Told::Sent(_)) =>
                                "builds told the coordinator",
                            _ => "it belongs to no project, so builds told nobody",
                        },
                        stall.why
                    ));
                }
                // No coordinator listens: builds tells the next one that does.
                Ok(_) => {}
                Err(error) => crate::output::note(format!(
                    "a Bazel run in {} stalled, and builds could not tell its coordinator: {}",
                    stall.run.checkout,
                    error.text()
                )),
            }
        }
    }

    fn hosts_loop(self: Arc<Self>) {
        let ssh = self.system.ssh(&self.places.root);
        let mut stalls = crate::stall::Watch::default();
        loop {
            if self.stopped.load(Ordering::SeqCst) {
                return;
            }
            // Each host keeps the person's count of simulator devices
            // booted; a host that fails stays as it is until the next round, and the dashboard
            // shows why. When the hosts or the count cannot be read, no
            // host changes, and the dashboard shows that error for every host.
            let upkeep_errors = match crate::host::all(&self.places)
                .and_then(|hosts| Ok((hosts, crate::simulator_devices::count(&self.places)?)))
            {
                Ok((hosts, count)) => {
                    let mut errors = Vec::new();
                    for host in hosts {
                        let devices = crate::simulator_lock::keep_kept_devices(
                            &self.places,
                            &ssh,
                            &host,
                            count,
                        );
                        if let Err(error) = devices {
                            errors.push((host.name, error.text()));
                        }
                    }
                    errors
                }
                Err(error) => vec![(
                    "every host".to_string(),
                    format!(
                        "reading the hosts and the count of simulator devices: {}",
                        error.text()
                    ),
                )],
            };
            {
                let mut state = self.state.lock().expect("no panic holding it");
                if state.page.upkeep_errors != upkeep_errors {
                    state.page.upkeep_errors = upkeep_errors;
                    self.changes.advance();
                }
            }
            let before = self
                .state
                .lock()
                .expect("no panic holding it")
                .page
                .actions
                .clone();
            let now_ms = (crate::job_claim::now_nanos() / 1_000_000) as u64;
            let actions = super::actions::read(&self.places, before.as_ref(), now_ms);
            self.tell_stalls(&mut stalls, &actions, now_ms);
            {
                let mut state = self.state.lock().expect("no panic holding it");
                if state.page.actions.as_ref() != Some(&actions) {
                    state.page.actions = Some(actions);
                    self.changes.advance();
                }
            }
            match super::hosts::read(&self.places, &ssh) {
                Ok(mut hosts) => {
                    let now = now_seconds();
                    let mut state = self.state.lock().expect("no panic holding it");
                    state
                        .host_load
                        .retain(|name, _| hosts.iter().any(|host| host.name == *name));
                    state.host_swap.retain(|name, _| {
                        name == "local" || hosts.iter().any(|host| host.name == *name)
                    });
                    for host in &mut hosts {
                        if let Some(memory) = &mut host.memory
                            && let Some(pages) = memory.swapped_pages
                        {
                            let samples = state.host_swap.entry(host.name.clone()).or_default();
                            memory.swapping_per_second =
                                super::hosts::swap_rate(samples, now, pages);
                        }
                        let kept = state.host_load.entry(host.name.clone()).or_default();
                        if let Some(load) = host.load {
                            kept.push_back((now, load[0]));
                        }
                        while kept
                            .front()
                            .is_some_and(|(at, _)| *at < now - HOST_LOAD_SECONDS)
                        {
                            kept.pop_front();
                        }
                        host.history = kept.iter().copied().collect();
                    }
                    if state.page.hosts != hosts {
                        state.page.hosts = hosts;
                        self.changes.advance();
                    }
                }
                Err(error) => crate::output::note(format!("reading the hosts: {}", error.text())),
            }
            match crate::host::read_memory_here(&ssh) {
                Ok(memory) => {
                    let mut page = super::hosts::MemoryPage::of(&memory);
                    let mut state = self.state.lock().expect("no panic holding it");
                    if let Some(pages) = page.swapped_pages {
                        let samples = state.host_swap.entry("local".to_string()).or_default();
                        page.swapping_per_second =
                            super::hosts::swap_rate(samples, now_seconds(), pages);
                    }
                    if state.page.local_memory.as_ref() != Some(&page) {
                        state.page.local_memory = Some(page);
                        self.changes.advance();
                    }
                }
                Err(error) => {
                    crate::output::note(format!("reading this Mac's memory: {error}"));
                    let mut state = self.state.lock().expect("no panic holding it");
                    if state.page.local_memory.take().is_some() {
                        self.changes.advance();
                    }
                }
            }
            // When a reading fails, the scan is dropped, so nothing judges
            // from an old one.
            let scan = match self.read_host_scan(&ssh) {
                Ok(scan) => Some(Arc::new(scan)),
                Err(error) => {
                    crate::output::note(format!(
                        "hosts: the daemon could not read the hosts' busy processes or which hosts refuse jobs: {}",
                        error.text()
                    ));
                    None
                }
            };
            let mut state = self.state.lock().expect("no panic holding it");
            state.page.host_scan = scan;
            self.changes.advance();
            drop(state);
            self.wait_to_ask_hosts();
        }
    }

    /// Waits until it is time to ask the hosts and the boxes again: sooner
    /// while a page watches, and at once when one starts to.
    fn wait_to_ask_hosts(&self) {
        let pace = if self.viewers.load(Ordering::SeqCst) > 0 {
            HOSTS_EVERY
        } else {
            IDLE_HOSTS_EVERY
        };
        let guard = self.viewing_lock.lock().expect("no panic holding it");
        let _ = self.viewing.wait_timeout(guard, pace);
    }

    /// Reads the cloud boxes on a thread of its own, since each running box
    /// takes a second to read over ssh.
    fn boxes_loop(self: Arc<Self>) {
        let ssh = self.system.ssh(&self.places.root);
        while !self.stopped.load(Ordering::SeqCst) {
            let reading = crate::cloud_worker::load::read(&self.places, &self.system, &ssh)
                .map_err(crate::fail::Fail::text);
            {
                let mut state = self.state.lock().expect("no panic holding it");
                let slots = state.page.host_slots();
                let rows = state
                    .boxes
                    .rows(reading, now_seconds(), slots.as_ref().ok());
                if state.page.boxes != rows {
                    state.page.boxes = rows;
                    self.changes.advance();
                }
            }
            self.wait_to_ask_hosts();
        }
    }

    /// What the daemon reads from the hosts' processes, this Mac's included.
    fn read_host_scan(
        &self,
        ssh: &crate::host::Ssh,
    ) -> crate::fail::Result<crate::health::Scanned> {
        let hosts = crate::host::all(&self.places)?;
        // Read before the scans, so a job that a process here started after
        // this reading counts as running (job_claim.rs).
        let holders = crate::job_claim::Holders::read()?;
        let scans = hosts
            .iter()
            .cloned()
            .zip(crate::checkout::parallel_map(&hosts, |host| {
                crate::host_scan::read(ssh, host, &self.places)
            }))
            .collect();
        Ok(crate::health::Scanned {
            scans,
            holders,
            at: now_seconds(),
        })
    }

    /// Judges health now from the last reading of the processes, with each
    /// claim read from its file now: a command that just wrote a claim
    /// (`note --state held`) asks for health next, before the next reading.
    /// None before the first reading. This function reads no new list of
    /// the processes, which takes seconds on a loaded machine, longer than a
    /// command waits; it only checks that each agent of the reading still
    /// runs (`model_tier::still_running`).
    pub fn health_now(&self) -> crate::fail::Result<Option<Health>> {
        let (inputs, sample) = {
            let state = self.state.lock().expect("no panic holding it");
            let Some(sample) = state.last_sample()? else {
                return Ok(None);
            };
            (HealthInputs::of(&state), sample.clone())
        };
        self.judge(inputs, now_seconds(), sample).map(Some)
    }

    /// Judges health at <now> from <sample>, the checkouts and their facts in
    /// <inputs>, and the claims as their files say now.
    fn judge(&self, inputs: HealthInputs, now: i64, sample: Sample) -> crate::fail::Result<Health> {
        let Sample { machine, places } = sample;
        let places = with_places_of(places, places_of(&self.places, &inputs.checkouts)?);
        let claimed = claimed_of(&inputs.checkouts, &inputs.facts, &places)?;
        // Read after the claims, so an item started since a claim is seen:
        // the feed's lists lag a write. Each store whose revision has not
        // moved since the feed read it is kept as read.
        let (_, kept) = self.lists.current();
        let loaded = crate::lists::store::load_all_after(&self.places, &kept);
        let unclaimed = unclaimed_of(
            &inputs.checkouts,
            &inputs.facts,
            &places,
            &crate::lists::kept_work::kept_worktrees(&loaded),
        )?;
        Ok(assess(
            now,
            machine,
            &places,
            claimed,
            crate::health::LeftBehind {
                worktrees: unclaimed,
                branches: crate::unlanded::unheld(inputs.loose, &loaded),
            },
        ))
    }

    /// Reads the processes and judges health now.
    pub fn sample_now(&self) -> std::result::Result<(), Arc<crate::fail::Fail>> {
        let health = self.read_processes().and_then(|(now, sample)| {
            let inputs = HealthInputs::of(&self.state.lock().expect("no panic holding it"));
            self.judge(inputs, now, sample).map_err(Arc::new)
        });
        let mut state = self.state.lock().expect("no panic holding it");
        let (reading, result) = match health {
            Ok(health) => (HealthReading::Read(Arc::new(health)), Ok(())),
            Err(error) => (
                HealthReading::Failed {
                    last: state
                        .page
                        .health
                        .as_ref()
                        .and_then(HealthReading::last)
                        .cloned(),
                    error: error.clone(),
                },
                Err(error),
            ),
        };
        state.page.health = Some(reading);
        self.changes.advance();
        result
    }

    fn read_processes(&self) -> std::result::Result<(i64, Sample), Arc<crate::fail::Fail>> {
        self.take_process_sample().map_err(|error| {
            let error = Arc::new(error);
            let mut state = self.state.lock().expect("no panic holding it");
            state.page.sample_error = Some(error.clone());
            self.changes.advance();
            error
        })
    }

    /// Updates the process and queue data as soon as the read finishes.
    fn take_process_sample(&self) -> crate::fail::Result<(i64, Sample)> {
        let now = now_seconds();
        let checkouts = self
            .state
            .lock()
            .expect("no panic holding it")
            .page
            .checkouts
            .clone();
        let places = places_of(&self.places, &checkouts)?;
        let machine = sample(&places, &self.places, now)?;
        let read_at = Moment::now();
        let sample = Sample { machine, places };
        let mut state = self.state.lock().expect("no panic holding it");
        let mut percent = HashMap::new();
        let mut cpu = HashMap::new();
        for process in &sample.machine.builds {
            let Some(used) = process.cpu_seconds else {
                // Said once for each process, not at every reading.
                if !state.cpu.contains_key(&process.pid) {
                    crate::output::note(format!(
                        "the CPU figures leave out process {} ({}), whose CPU time macOS gives only to its user and root",
                        process.pid, process.name
                    ));
                }
                cpu.insert(process.pid, None);
                continue;
            };
            if let Some(Some((before, at))) = state.cpu.get(&process.pid) {
                let seconds = read_at.duration_since(*at).as_secs_f64();
                if seconds > 0.0 {
                    percent.insert(process.pid, ((used - before) / seconds * 100.0).max(0.0));
                }
            }
            cpu.insert(process.pid, Some((used, read_at)));
        }
        state.cpu = cpu;
        state.page.cpu_percent = percent;
        state.page.load.push_back((now, sample.machine.load[0]));
        while state.page.load.len() > LOAD_KEPT {
            state.page.load.pop_front();
        }
        state.page.sample = Some(sample.clone());
        state.page.sample_error = None;
        self.changes.advance();
        Ok((now, sample))
    }

    /// Waits until the state moved past <seen>, and returns the new version.
    pub fn wait_change(&self, seen: u64) -> u64 {
        self.changes.wait_after(seen)
    }

    /// The lists JSON the page reads: the stores as last read, and
    /// each running item's worktree joined with its claim and git. The same
    /// `Arc` comes back until one of those changes, so a caller sends the
    /// lists only when it is not the one it sent last.
    pub fn lists_json(&self) -> crate::fail::Result<Arc<String>> {
        let now = now_seconds();
        let (version, snapshot) = self.lists.current();
        let claims: Vec<(String, ClaimFacts)> = running_worktrees(&snapshot)
            .into_iter()
            .map(|worktree| (worktree.clone(), self.claim_facts(&worktree)))
            .collect();
        // A reading of the processes that failed leaves the sessions
        // unknown, as before the first reading: the page shows that error.
        let running: Option<Vec<Running>> = {
            let state = self.state.lock().expect("no panic holding it");
            state
                .last_sample()
                .ok()
                .flatten()
                .map(|sample| sample.machine.claude_sessions.clone())
        };
        let key: ServedKey = (
            version,
            crate::text::local_day(now),
            claims.iter().map(|(_, facts)| facts.clone()).collect(),
            running.clone(),
        );
        let mut served = self.served.lock().expect("no panic holding it");
        if let Some((built, json)) = &*served
            && *built == key
        {
            return Ok(json.clone());
        }
        let view = compose(
            &snapshot,
            &|worktree| {
                claims
                    .iter()
                    .find(|(w, _)| w == worktree)
                    .map(|(_, facts)| facts.clone())
                    .expect("every running worktree was asked")
            },
            running.as_deref(),
        );
        let json = Arc::new(
            serde_json::to_string(&super::lists::Served { projects: view })
                .expect("the lists serialize"),
        );
        *served = Some((key, json.clone()));
        Ok(json)
    }

    /// The version of the stores as last read: it moves each time a read finds
    /// a store changed.
    pub fn lists_version(&self) -> u64 {
        self.lists.current().0
    }

    /// The main checkout of the repo that holds project <project>'s design
    /// files (`lists::design_repo`), and the repo's globs; None when the
    /// lists hold no such project or the project has no design files.
    pub(super) fn design_repo(
        &self,
        project: &str,
    ) -> Option<crate::fail::Result<(PathBuf, Globs)>> {
        let (_, snapshot) = self.lists.current();
        let (repo, globs) = match super::lists::project_design_repo(&snapshot, project)? {
            Ok(found) => found?,
            Err(error) => return Some(Err(error)),
        };
        Some(Ok((
            self.places.home.join(crate::host::clone_path(&repo)),
            globs,
        )))
    }

    /// The main checkout of the repo that holds project <project>'s design
    /// files, as `design_repo` finds it.
    fn design_checkout(&self, project: &str) -> Option<crate::fail::Result<PathBuf>> {
        Some(self.design_repo(project)?.map(|(main, _)| main))
    }

    /// The Designs page of project <project>, drawn now from origin/main,
    /// with the scratch boards of the repo's worktrees when <here>
    /// (`scratch_json`); None when the lists hold no such project or it
    /// has no design files.
    pub fn designs_page(&self, project: &str, here: bool) -> Option<crate::fail::Result<String>> {
        Some(self.design_checkout(project)?.and_then(|repo| {
            super::designs::page(
                project,
                &repo,
                &self.places.design_system_cache(),
                super::designs::standing(&self.places, project),
                scratch_json(here, || super::scratch_view::scratch_list(project, &repo)),
            )
        }))
    }

    /// Asks the design session listening for project <project> to publish its
    /// designs at <rev>; None when the lists hold no such project or it has
    /// no design files.
    pub fn ask_publish(
        &self,
        project: &str,
        rev: &str,
    ) -> Option<crate::fail::Result<crate::lists::publish::Request>> {
        Some(self.design_checkout(project)?.and_then(|repo| {
            super::designs::ask(
                &self.places,
                &self.sessions(),
                project,
                &repo,
                rev,
                now_seconds(),
            )
        }))
    }

    /// Board <name> of project <project>'s design files at <commit>, as a
    /// frame of the Designs page loads it.
    pub fn designs_board(
        &self,
        project: &str,
        commit: &str,
        name: &str,
    ) -> Option<crate::fail::Result<String>> {
        Some(self.design_checkout(project)?.and_then(|repo| {
            super::designs::board(&repo, commit, name, &self.places.design_dirs())
        }))
    }

    /// Group <n> of project <project>'s colors at <commit>, as a frame of
    /// the Designs page loads it.
    pub fn designs_colors(
        &self,
        project: &str,
        commit: &str,
        n: usize,
    ) -> Option<crate::fail::Result<String>> {
        Some(self.design_checkout(project)?.and_then(|repo| {
            super::designs::color_group(&repo, commit, n, &self.places.design_dirs())
        }))
    }

    /// Project <project>'s colors' comparison at <commit>, as a frame of the
    /// Designs page loads it.
    pub fn designs_colors_comparison(
        &self,
        project: &str,
        commit: &str,
    ) -> Option<crate::fail::Result<String>> {
        Some(self.design_checkout(project)?.and_then(|repo| {
            super::designs::color_comparison(&repo, commit, &self.places.design_dirs())
        }))
    }

    /// Component <name>'s preview of project <project>'s design system at
    /// <commit>, as a frame of the Designs page loads it.
    pub fn designs_preview(
        &self,
        project: &str,
        commit: &str,
        name: &str,
    ) -> Option<crate::fail::Result<String>> {
        Some(self.design_checkout(project)?.and_then(|repo| {
            super::designs::preview(&repo, commit, name, &self.places.design_dirs())
        }))
    }

    /// The name of the repo that holds project <project>'s design files and
    /// its main checkout, as `design_repo` finds them.
    fn design_repo_named(&self, project: &str) -> Option<crate::fail::Result<(String, PathBuf)>> {
        Some(self.design_checkout(project)?.and_then(|main| {
            let name = main
                .file_name()
                .and_then(|name| name.to_str())
                .ok_or_else(|| {
                    crate::fail::Fail::Message(format!("{} names no repo", main.display()))
                })?
                .to_string();
            Ok((name, main))
        }))
    }

    /// The page of component <name>'s shots in project <project>, at the
    /// commit origin/main names; <here> when it is asked for on this Mac.
    pub fn component_shots_page(
        &self,
        project: &str,
        name: &str,
        here: bool,
    ) -> Option<crate::fail::Result<String>> {
        Some(self.design_repo_named(project)?.and_then(|(repo, main)| {
            super::component_shots::page(&self.places, project, &repo, &main, name, here)
        }))
    }

    /// What the component page shows of component <name> of project
    /// <project> at <commit> (`component_shots::shots`).
    pub fn component_shots(
        &self,
        project: &str,
        commit: &str,
        name: &str,
    ) -> Option<crate::fail::Result<super::component_shots::Shots>> {
        Some(self.design_repo_named(project)?.and_then(|(repo, _)| {
            let lanes = crate::repo_lanes::of(&self.places, &repo)?;
            super::component_shots::shots(
                &self.places,
                &repo,
                commit,
                name,
                &lanes,
                &|lane, prefix| self.runs.shots_page(&repo, lane, prefix),
            )
        }))
    }

    /// Takes component <name>'s shots of <commit> of project <project>'s
    /// repo where builds has none cached (`component_shots::start`).
    pub fn capture_component(
        &self,
        project: &str,
        commit: &str,
        name: &str,
    ) -> Option<crate::fail::Result<()>> {
        Some(self.design_repo_named(project)?.and_then(|(repo, _)| {
            let lanes = crate::repo_lanes::of(&self.places, &repo)?;
            super::component_shots::start(
                &self.places,
                &self.runs,
                (&repo, project),
                commit,
                name,
                &lanes,
            )
        }))
    }

    /// The <side> picture of the pair <shot> on <lane> in the run builds
    /// keeps of <commit> of project <project>'s repo.
    pub fn shot_picture(
        &self,
        project: &str,
        commit: &str,
        lane: &str,
        shot: &str,
        side: super::component_shots::Side,
    ) -> Option<crate::fail::Result<Option<Vec<u8>>>> {
        Some(self.design_repo_named(project)?.and_then(|(repo, _)| {
            let lane = crate::repo_lanes::parse(&self.places, &repo, lane)?;
            super::component_shots::picture(&self.places, &repo, commit, lane, shot, side)
        }))
    }

    /// Where the rules review of the commits of <worktree>, a worktree of the
    /// project of <lists>, stands (`review_cards::standing`): None when
    /// land would take them as far as the review goes, or when they need no
    /// review.
    pub(super) fn rules_review(
        &self,
        lists: &crate::lists::Lists,
        worktree: &crate::review::verdicts::Worktree,
    ) -> std::result::Result<Option<ItemWait>, String> {
        let Some(newest) = worktree.git.ahead.first() else {
            return Ok(None);
        };
        let store = crate::lists::store::Store::named(&self.places, &lists.project)
            .map_err(crate::fail::Fail::text)?;
        let Some(verdict) =
            self.review_queries
                .request(&self.review_reads, &store, lists, worktree)
        else {
            return Ok(Some(ItemWait::RulesReview(ReviewWait::Checking)));
        };
        super::review_cards::standing(&store, &newest.full, verdict?.as_ref())
    }

    /// The claim and git facts of the worktree at <worktree>; no agent and no
    /// commits for one the daemon doesn't list.
    fn claim_facts(&self, worktree: &str) -> ClaimFacts {
        let state = self.state.lock().expect("no panic holding it");
        let facts = state.page.facts.get(Path::new(worktree));
        let claim = facts.and_then(|f| f.claim.as_ref());
        ClaimFacts {
            agent: claim.map(|c| c.who.clone()),
            note: claim.and_then(|c| c.note_text().map(str::to_string)),
            note_state: claim.and_then(|c| c.state().map(str::to_string)),
            waiting_to_land: facts
                .and_then(|f| f.git.as_ref())
                .and_then(SideGit::side)
                .map_or(0, |git| git.ahead.len()),
        }
    }

    /// The whole state, as the page reads it.
    pub fn page(&self) -> crate::fail::Result<Page> {
        let space = volume_space(&self.places.root)?;
        let (_, snapshot) = self.lists.current();
        let version = self.changes.current();
        let state = self.state.lock().expect("no panic holding it").page.clone();
        let machine = state.sample.as_ref().map(|sample| &sample.machine);
        let last_health = state.health.as_ref().and_then(HealthReading::last);
        let mut repos: Vec<RepoPage> = Vec::new();
        for found in &state.checkouts {
            let repo_name = found.repo();
            if !repos.iter().any(|r| r.name == repo_name) {
                repos.push(RepoPage {
                    name: repo_name.clone(),
                    checkouts: Vec::new(),
                });
            }
            let facts = state.facts.get(&found.top).cloned().unwrap_or_default();
            // Each build's place is an index into the sample's list of
            // places, so the page looks this checkout up in that list.
            let place = state
                .sample
                .as_ref()
                .and_then(|sample| sample.places.iter().position(|p| p.top == found.top));
            let processes: Vec<ProcessPage> = match (machine, place) {
                (Some(machine), Some(at)) => machine
                    .builds
                    .iter()
                    .filter(|b| b.place == at)
                    .map(|b| ProcessPage {
                        pid: b.pid,
                        started: b.started,
                        name: b.name.clone(),
                        cpu: state.cpu_percent.get(&b.pid).copied(),
                        memory: b.memory,
                    })
                    .collect(),
                _ => Vec::new(),
            };
            let mut checkout = CheckoutPage {
                name: found.name(),
                path: found.top.display().to_string(),
                main: found.is_main(),
                branch: facts.branch.clone(),
                // The card's state, which `judge_card` gives below.
                state: None,
                claim: facts.claim.clone(),
                git: facts.git.clone(),
                build_folder: facts.build_folder.clone(),
                activity: Activity {
                    cpu: processes.iter().filter_map(|p| p.cpu).sum(),
                    memory: processes.iter().map(|p| p.memory).sum(),
                    started: processes.iter().map(|p| p.started).min(),
                    processes,
                },
                words: Default::default(),
                landings: None,
                errors: Vec::new(),
            };
            let repo = repos
                .iter_mut()
                .find(|r| r.name == repo_name)
                .expect("added above");
            if found.is_main() {
                checkout.words = super::cards::main_words(&checkout);
            } else {
                let seen = Seen {
                    live: found,
                    name: &checkout.name,
                    repo: &repo.name,
                    claim: checkout.claim.as_ref(),
                    git: checkout.git.as_ref(),
                    branch: checkout.branch.as_deref(),
                };
                let worked = last_health.and_then(|health| health.worktree(&checkout.path));
                let judged = self.judge_card(
                    &snapshot,
                    &seen,
                    worked,
                    machine.map(|machine| &machine.shells),
                );
                checkout.landings = worked.map(|w| w.landings.clone());
                checkout.errors.extend(judged.errors);
                checkout.state = Some(judged.state.word().to_string());
                checkout.words = match &judged.kept {
                    Some((item, card)) => super::cards::kept_words(&checkout, item.clone(), card),
                    None => {
                        super::cards::words(&checkout, judged.state, &judged.items, &judged.waits)
                    }
                };
            }
            repo.checkouts.push(checkout);
        }
        let queued = state
            .actions
            .as_ref()
            .and_then(|reading| reading.queued.as_ref().ok());
        let simulator = crate::simulator_devices::figures(&self.places, queued.map(Vec::as_slice))?;
        let now_ms = (crate::job_claim::now_nanos() / 1_000_000) as u64;
        let actions = state
            .actions
            .as_ref()
            .map(|reading| super::actions::page(reading, now_ms));
        let health = last_health.map(|health| health.as_ref().clone());
        let host_slots = state.host_slots();
        Ok(Page {
            version,
            generated_at: now_seconds(),
            root: self.places.root.display().to_string(),
            volume: VolumePage {
                disk: self.rules.disk_space(space.free_kib),
                size_kib: space.size_kib,
            },
            load: machine.map(|m| LoadPage {
                now: m.load,
                cores: m.cores,
                history: state.load.into(),
            }),
            health,
            health_error: state
                .sample_error
                .as_deref()
                .or_else(|| state.health.as_ref().and_then(HealthReading::failure))
                .map(ToString::to_string),
            hosts: state.hosts,
            boxes: state.boxes,
            host_slots,
            local_memory: state.local_memory,
            host_cpu: state.host_cpu,
            upkeep_errors: state.upkeep_errors,
            fix_error: state.fix_error,
            actions,
            simulator,
            repos,
        })
    }
}

impl Model {
    /// The cards of the side worktrees, as the dashboard judges them now (`judge_card`): each with the project whose
    /// lists it shows under; None before the daemon's first reading of the
    /// processes, which says where agent shells are active and which app
    /// builds run. The recorder of the cards' states (card_recorder.rs)
    /// reads them.
    pub fn cards(&self) -> crate::fail::Result<Option<Vec<CardNow>>> {
        let (_, snapshot) = self.lists.current();
        let (checkouts, facts, machine, health) = {
            let state = self.state.lock().expect("no panic holding it");
            let Some(sample) = &state.page.sample else {
                return Ok(None);
            };
            (
                state.page.checkouts.clone(),
                state.page.facts.clone(),
                sample.machine.clone(),
                state
                    .page
                    .health
                    .as_ref()
                    .and_then(HealthReading::last)
                    .cloned(),
            )
        };
        let mut cards = Vec::new();
        for live in &checkouts {
            if live.is_main() {
                continue;
            }
            let Some(facts) = facts.get(&live.top) else {
                // The daemon has not read the worktree yet.
                cards.push(CardNow {
                    worktree: live.top.display().to_string(),
                    lists: CardLists::Unread,
                    state: CardState::WaitsUnread,
                    items: Vec::new(),
                });
                continue;
            };
            let repo = live.repo();
            let name = live.name();
            let seen = Seen {
                live,
                name: &name,
                repo: &repo,
                claim: facts.claim.as_ref(),
                git: facts.git.as_ref(),
                branch: facts.branch.as_deref(),
            };
            let path = live.top.display().to_string();
            let worked = health.as_ref().and_then(|health| health.worktree(&path));
            let judged = self.judge_card(&snapshot, &seen, worked, Some(&machine.shells));
            cards.push(CardNow {
                worktree: live.top.display().to_string(),
                lists: judged.lists,
                state: judged.state,
                items: match &judged.kept {
                    Some((item, _)) => vec![item.id],
                    None => judged.items.iter().map(|item| item.id).collect(),
                },
            });
        }
        Ok(Some(cards))
    }

    /// Judges the card of the side worktree <seen>, whose runs <worked>
    /// holds as the last health reading placed them, from the lists in
    /// <snapshot> and the last process reading's <shells>. The dashboard draws its card
    /// from what this returns, and the recorder of the cards' states records
    /// its state, so the two never disagree.
    fn judge_card(
        &self,
        snapshot: &std::result::Result<Vec<crate::lists::store::Loaded>, String>,
        seen: &Seen,
        worked: Option<&crate::health::WorktreeHealth>,
        shells: Option<&crate::shells::Shells>,
    ) -> Judged {
        let mut errors = Vec::new();
        let top = Path::new(&seen.live.top);
        let path = seen.live.top.display().to_string();
        let project = checkout_lists(snapshot, seen.live, seen.repo);
        let (project, lists) = match project {
            Ok(Some(project)) => (Some(project), CardLists::Project(project.project.clone())),
            Ok(None) => (None, CardLists::None),
            Err(error) => {
                errors.push(format!(
                    "The daemon can't choose this worktree's lists: {error}"
                ));
                (None, CardLists::Unread)
            }
        };
        let mut worktree = worktree_state(seen.claim, seen.git);
        let items = project
            .map(|lists| super::lists::running_items(lists, &path))
            .unwrap_or_default();
        // While a landing runs, git shows the commits that the landing
        // checked out, so the card judges no rules review from them.
        let landing = worked.is_some_and(|worked| !worked.landings.is_empty());
        let judged_git = seen.git.filter(|_| !landing);
        let ready = worktree == CardState::ReadyToLand;
        // The card shows the rules review only between commits waiting to land
        // and Ready to land.
        let rules = match (project, judged_git) {
            (Some(lists), Some(SideGit::Side(Ok(git)))) if ready => {
                let reviewed = crate::review::verdicts::Worktree {
                    repo: seen.repo,
                    top,
                    branch: seen.branch,
                    git,
                };
                Some(self.rules_review(lists, &reviewed))
            }
            _ => None,
        };
        let review = match rules {
            Some(Ok(standing)) => standing,
            Some(Err(error)) => {
                errors.push(format!(
                    "The daemon can't read the rules review of this worktree's commits: {error}"
                ));
                // The card shows the read failure instead of a review verdict.
                worktree = CardState::WaitsUnread;
                None
            }
            None => None,
        };
        let runs: Vec<ItemWait> = worked
            .into_iter()
            .flat_map(crate::health::WorktreeHealth::branch_runs)
            .map(|(run, _)| run)
            .map(ItemWait::Run)
            .collect();
        let shell = shells.is_some_and(|shells| {
            shells
                .active
                .contains(&format!("{}/{}", seen.repo, seen.name))
        });
        let waits = match project
            .map(|lists| super::lists::running_waits(lists, &path))
            .transpose()
        {
            Ok(running) => Some(super::cards::ranked(
                running
                    .unwrap_or_default()
                    .into_iter()
                    .chain(runs)
                    .chain(review),
            )),
            Err(error) => {
                errors.push(format!(
                    "The daemon can't read what this worktree's running items wait on: {error}"
                ));
                None
            }
        };
        // A worktree an item keeps, with no agent, holds that item's work:
        // its card says what the item waits on.
        let kept = project
            .and_then(|lists| {
                crate::lists::kept_work::kept_in(lists, &path).map(|item| (lists, item))
            })
            .filter(|_| seen.claim.is_none())
            .map(|(lists, item)| {
                let running = RunningItem {
                    id: item.id.0,
                    title: item.title.clone(),
                };
                match super::lists::kept_card(lists, item) {
                    Ok(card) => Ok((running, card)),
                    Err(error) => {
                        errors.push(format!(
                            "The daemon can't read what the item this worktree keeps waits on: {error}"
                        ));
                        Err(running)
                    }
                }
            });
        let state = super::cards::card_state(
            worktree,
            shell,
            waits.as_deref(),
            kept.as_ref()
                .map(|kept| kept.as_ref().map(|(_, card)| card).map_err(|_| ())),
        );
        let (items, kept) = match kept {
            Some(Ok(kept)) => (items, Some(kept)),
            // The card lists the item it could not read the waits of.
            Some(Err(running)) => (vec![running], None),
            None => (items, None),
        };
        Judged {
            lists,
            state,
            items,
            waits: waits.unwrap_or_default(),
            kept,
            errors,
        }
    }
}

fn checkout_lists<'a>(
    stores: &'a std::result::Result<Vec<crate::lists::store::Loaded>, String>,
    live: &Checkout,
    repo: &str,
) -> std::result::Result<Option<&'a crate::lists::Lists>, String> {
    let claimed = live.claimed_project().map_err(crate::fail::Fail::text)?;
    crate::lists::store::lists_of(stores, &live.top, repo, claimed.as_deref())
}

/// What the daemon reads of a side worktree to judge its card.
struct Seen<'a> {
    live: &'a Checkout,
    name: &'a str,
    repo: &'a str,
    claim: Option<&'a Claim>,
    git: Option<&'a SideGit>,
    branch: Option<&'a str>,
}

/// A side worktree's card as `Model::judge_card` finds it.
struct Judged {
    /// The project whose lists the card shows under.
    lists: CardLists,
    state: CardState,
    /// The items it lists: the running items, or the item that keeps it
    /// when the daemon could not read that item's waits.
    items: Vec<RunningItem>,
    /// What it waits on, as `cards::ranked` orders it.
    waits: Vec<ItemWait>,
    /// The item that keeps it with no agent, and what its waits stand at.
    kept: Option<(RunningItem, KeptCard)>,
    /// What the daemon could not read, which the card shows.
    errors: Vec<String>,
}

/// The lists a card shows under.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CardLists {
    /// Those of this project.
    Project(String),
    /// None: no project holds the worktree's repo.
    None,
    /// The daemon could not choose the project, and the card says why.
    Unread,
}

/// A side worktree's card now, for the recorder of the cards' states.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CardNow {
    pub worktree: String,
    pub lists: CardLists,
    pub state: CardState,
    /// The ids of the items the card lists.
    pub items: Vec<u32>,
}

/// The scratch boards that <list> lists, as a page shows them: null unless
/// <here>, since they are files that no commit holds, which the dashboard
/// shows only on this Mac; else `boards`, or the `error` that stops the
/// listing.
fn scratch_json(
    here: bool,
    list: impl FnOnce() -> crate::fail::Result<Vec<super::scratch_view::ScratchBoard>>,
) -> Option<super::scratch_view::Scratch> {
    use super::scratch_view::Scratch;
    if !here {
        return None;
    }
    Some(match list() {
        Ok(boards) => Scratch::Boards { boards },
        Err(error) => Scratch::Failed {
            error: error.text(),
        },
    })
}

/// <places>, the places of the last reading of the processes, with each of
/// <listed> that the reading predates, such as a worktree `builds new` made
/// since. The reading found no process there, so it has none to miss.
fn with_places_of(mut places: Vec<Place>, listed: Vec<Place>) -> Vec<Place> {
    for place in listed {
        if !places.iter().any(|known| known.top == place.top) {
            places.push(place);
        }
    }
    places
}

/// The claimed side worktrees of <checkouts>, with <commits>, the `git
/// commit`s that ran when the daemon last read the processes.
fn claimed_of(
    checkouts: &[Checkout],
    facts: &HashMap<PathBuf, Facts>,
    places: &[Place],
) -> crate::fail::Result<Vec<Claimed>> {
    let mut claimed = Vec::new();
    for checkout in checkouts {
        // The claim is read now, not taken from the facts: a command that
        // just wrote one (`note --state held`) asks for health next, before
        // the change has come through FSEvents.
        let claim = Claim::read_with_time(&checkout.claim_file())?;
        let Some((claim, noted_at)) = &claim else {
            continue;
        };
        // A claimed worktree that the daemon or the last reading of the
        // processes lacks would be left out, and health would judge it as one
        // with no claim, so the judgment fails and the next one reads it.
        let Some(Facts {
            git: Some(SideGit::Side(git)),
            branch,
            ..
        }) = facts.get(&checkout.top)
        else {
            crate::fail!(
                "health could not read the claims: the daemon has not read {} yet",
                checkout.top.display()
            )
        };
        let Some(place) = places.iter().position(|p| p.top == checkout.top) else {
            crate::fail!(
                "health could not read the claims: the last reading of the processes has no place for {}",
                checkout.top.display()
            )
        };
        claimed.push(Claimed {
            place,
            claim: claim.clone(),
            branch: branch.clone(),
            git: git.clone(),
            noted_at: *noted_at,
        });
    }
    Ok(claimed)
}

/// The unclaimed side worktrees of <checkouts>, leaving out the worktrees in
/// <kept>, which open items keep. No other worktree holds an agent's work:
/// builds names no job worktree as a side worktree. When <kept> is why builds
/// cannot read the stores, each worktree carries that reason.
fn unclaimed_of(
    checkouts: &[Checkout],
    facts: &HashMap<PathBuf, Facts>,
    places: &[Place],
    kept: &std::result::Result<Vec<String>, String>,
) -> crate::fail::Result<Vec<Unclaimed>> {
    let mut unclaimed = Vec::new();
    for checkout in checkouts {
        if !checkout.is_side()
            || kept
                .as_ref()
                .is_ok_and(|kept| kept.contains(&checkout.top.display().to_string()))
        {
            continue;
        }
        let Some(SideGit::Side(git)) = facts
            .get(&checkout.top)
            .and_then(|facts| facts.git.as_ref())
        else {
            continue;
        };
        if Claim::read(&checkout.claim_file())?.is_some() {
            continue;
        }
        let Some(place) = places.iter().position(|p| p.top == checkout.top) else {
            continue;
        };
        unclaimed.push(Unclaimed {
            place,
            git: git.clone(),
        });
    }
    Ok(unclaimed)
}

/// What the claim and commits of a side worktree say of its card,
/// first match wins:
///
///     WaitingOnYou  its note says so: a question or step only the person
///                   can take
///     Paused        its note says held: kept on purpose with no work
///                   running, commits waiting to land or not
///     ReadyToLand   commits waiting to land, claimed or not: unclaimed
///                   ones are work an agent left behind
///     WindingDown   its note says so: the agent's last item, then its
///                   handoff
///     Working       claimed, none of the above
///     Free          unclaimed, nothing waiting to land
///
/// `cards::card_state` then gives the card its state from this and what the
/// worktree waits on.
pub fn worktree_state(claim: Option<&Claim>, git: Option<&SideGit>) -> CardState {
    let ahead = git
        .and_then(SideGit::side)
        .is_some_and(|g| !g.ahead.is_empty());
    let Some(claim) = claim else {
        return if ahead {
            CardState::ReadyToLand
        } else {
            CardState::Free
        };
    };
    if claim.state() == Some("waiting-on-you") {
        return CardState::WaitingOnYou;
    }
    if claim.is_held() {
        return CardState::Paused;
    }
    if ahead {
        return CardState::ReadyToLand;
    }
    if claim.state() == Some("winding-down") {
        return CardState::WindingDown;
    }
    CardState::Working
}

#[derive(Serialize, Deserialize)]
pub struct Page {
    pub version: u64,
    pub generated_at: i64,
    pub root: String,
    pub volume: VolumePage,
    pub load: Option<LoadPage>,
    /// The last health reading.
    pub health: Option<Health>,
    /// Why the daemon could not read processes or judge health.
    pub health_error: Option<String>,
    /// Every recorded host besides this Mac, with its load.
    pub hosts: Vec<super::hosts::HostPage>,
    /// The cloud boxes' rows of the hosts table.
    pub boxes: Vec<super::boxes::BoxRow>,
    /// Each host's NativeLink slots, by host name, a cloud box's included, or
    /// why the daemon has none.
    pub host_slots: Result<BTreeMap<String, super::actions::Slots>, String>,
    /// The hosts whose simulator devices could not be kept to the person's
    /// count, each with what went wrong.
    pub upkeep_errors: Vec<(String, String)>,
    /// Why the last `builds fix` run failed, so that some fixes may not have
    /// run.
    pub fix_error: Option<String>,
    /// This Mac's memory, for its row of the hosts table.
    pub local_memory: Option<super::hosts::MemoryPage>,
    /// Each host's share of all its cores in use, in whole percent, by host
    /// name (`local` for this Mac), for its row of the hosts table.
    pub host_cpu: BTreeMap<String, u32>,
    /// The actions table: each NativeLink worker's slots and what its
    /// actions hold, the actions that wait in the scheduler's queue, and the
    /// Bazel invocations that builds runs; None before the daemon's first
    /// reading.
    pub actions: Option<super::actions::ActionsPage>,
    /// For each host that keeps simulator devices, the devices booted there
    /// and the jobs that wait for one and that it can take.
    pub simulator: Vec<crate::simulator_devices::Figure>,
    pub repos: Vec<RepoPage>,
}

#[derive(Serialize, Deserialize)]
pub struct VolumePage {
    #[serde(flatten)]
    pub disk: DiskSpace,
    pub size_kib: u64,
}

#[derive(Serialize, Deserialize)]
pub struct LoadPage {
    pub now: [f64; 3],
    pub cores: usize,
    /// (seconds since 1970, 1-minute load) for the last ten minutes.
    pub history: Vec<(i64, f64)>,
}

#[derive(Serialize, Deserialize)]
pub struct RepoPage {
    pub name: String,
    pub checkouts: Vec<CheckoutPage>,
}

#[derive(Serialize, Deserialize)]
pub struct CheckoutPage {
    pub name: String,
    pub path: String,
    pub main: bool,
    pub branch: Option<String>,
    pub claim: Option<Claim>,
    pub git: Option<SideGit>,
    pub state: Option<String>,
    /// Its Bazel output base; None until it has one.
    pub build_folder: Option<BuildFolder>,
    pub activity: Activity,
    /// The words of the worktree's card (cards.rs).
    pub words: super::cards::Words,
    /// The `builds land` processes that land in it, running or waiting for
    /// another landing (health.rs); the card shows them. None until health
    /// has read the worktree.
    pub landings: Option<Vec<crate::health::LandingRun>>,
    /// What the daemon could not read to say where the worktree's work
    /// stands, which the card shows: the claim's project, the project's
    /// lists, or its rules review.
    pub errors: Vec<String>,
}

#[derive(Default, Serialize, Deserialize)]
pub struct Activity {
    pub processes: Vec<ProcessPage>,
    /// CPU in percent of one core, summed.
    pub cpu: f64,
    pub memory: u64,
    /// When the oldest of the processes started, seconds since 1970.
    pub started: Option<i64>,
}

#[derive(Serialize, Deserialize)]
pub struct ProcessPage {
    pub pid: i32,
    pub started: i64,
    pub name: String,
    /// Percent of one core since the last sample; None on a process's first.
    pub cpu: Option<f64>,
    pub memory: u64,
}

#[cfg(test)]
#[path = "model_tests.rs"]
mod tests;
