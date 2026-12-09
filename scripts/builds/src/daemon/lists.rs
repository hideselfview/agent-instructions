//! The lists as the page reads them: the store's folder followed live, and
//! the lists JSON built from what was read and each
//! running item's worktree.
//!
//! `Feed` follows `Places::lists` with an FSEvents stream and, after the
//! settle delay, asks each store's database whether anything committed to it
//! since the last read (`db::Watch`). Events alone prove nothing: a review's
//! log and SQLite's own files sit in the same folders, and opening a
//! connection changes those files. When a database changed, the feed asks
//! each store for its last write's version: a store that has not moved is not
//! read again (a hook run's write reads no lists), and the reads that found a
//! store changed are counted. The app build figures are read again whenever
//! a database changed, and each minute, since they count the runs of a window
//! that ends now. A store whose database changed gets SQLite's integrity
//! checks again (`Store::integrity`), at most once every
//! `INTEGRITY_EVERY_SECONDS`: the checks read the whole database, which
//! costs more than every other read of the feed together, and only a write
//! from outside builds breaks what they check. A store that fails its check
//! is served as the JSON's `error`; nothing repairs it.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use super::fsevents::Stream;
use super::model::SETTLE;
use crate::health_stillness::Progress;
use crate::lists::design_paths::Globs;
use crate::lists::store::{Loaded, database_paths, load_paths, reload, stores};
use crate::lists::view::{ClaimFacts, View};
use crate::places::Places;

type Snapshot = Result<Vec<Loaded>, String>;
type ProgressRead = Result<Progress, String>;

struct Readings {
    version: u64,
    snapshot: Arc<Snapshot>,
    progress: Arc<ProgressRead>,
}

/// The least time between the end of one read and the start of the next:
/// stores that other processes commit to every few seconds (every build and
/// agent writes to them) would otherwise keep the reading thread reading
/// without a pause, and a read costs a second or more of one core.
const REST: Duration = Duration::from_secs(1);
/// The least time between two integrity checks of one store, in seconds: a
/// store whose database changes meanwhile is checked once this time has
/// passed since its last check, at the reading thread's next read, which
/// comes at least once a minute.
const INTEGRITY_EVERY_SECONDS: i64 = 5 * 60;

/// How many times as long as its last read took the reading thread rests
/// before the next one, when that is longer than `REST`: it spends at most
/// a fifth of its time reading.
const REST_PER_READ: u32 = 4;

/// How long the reading thread rests after a read that took <took>. A change
/// that comes during the rest is read when the rest ends, with every other
/// change that came, so the feed lags a busy store by the rest and never
/// serves a wrong state.
fn rest_after(took: Duration) -> Duration {
    (took * REST_PER_READ).max(REST)
}

/// The last integrity check of a store's database.
#[derive(Clone)]
struct Checked {
    /// What the checks found.
    found: Vec<String>,
    /// When they ran, by the feed's clock.
    at: i64,
    /// Whether the database changed since.
    owed: bool,
}

pub struct Feed {
    places: Places,
    /// The version counts reads that changed what is served; the snapshot is
    /// what the last of them read.
    current: Mutex<Readings>,
    /// The app build figures' JSON (hook_stats.rs) as the last read built it.
    hooks: Mutex<Arc<String>>,
    /// The minute (seconds since 1970 over 60) the app build figures' JSON was built
    /// in.
    hooks_minute: AtomicI64,
    /// What the records of the app build figures' JSON were when it was built.
    hooks_mark: Mutex<crate::hook_stats::DashboardMark>,
    /// The time now, in seconds since 1970, at which the hook runs' 12-hour
    /// window ends and from which the integrity checks are paced; the wall
    /// clock, except in a test that sets it.
    clock: Box<dyn Fn() -> i64 + Send + Sync>,
    /// Each database file in a store's folder, by path, with what tells
    /// whether it changed.
    watches: Mutex<HashMap<PathBuf, crate::db::Watch>>,
    /// The last integrity check of each store's database, by project.
    integrity: Mutex<BTreeMap<String, Checked>>,
    dirty: AtomicBool,
    wake: Condvar,
    wake_lock: Mutex<()>,
    listener: Mutex<Option<Listener>>,
    stream: Mutex<Option<Stream>>,
    /// How many reads the reading thread has made since the first.
    #[cfg(test)]
    reads: std::sync::atomic::AtomicU64,
}

impl Feed {
    /// Reads the stores and follows their folder. A folder that can't be
    /// made or followed is said on stderr, as the model does for the
    /// checkouts, and the stores are still served as read at start.
    pub fn start(places: Places) -> Arc<Feed> {
        Feed::start_with_clock(places, Box::new(crate::app_timing::now))
    }

    /// `start`, with <clock> telling the time the hook runs' window ends at.
    pub fn start_with_clock(
        places: Places,
        clock: Box<dyn Fn() -> i64 + Send + Sync>,
    ) -> Arc<Feed> {
        let dir: PathBuf = places.lists.clone();
        if let Err(error) = std::fs::create_dir_all(&dir) {
            crate::output::note(format!("creating {}: {error}", dir.display()));
        }
        // Taken before the first read: a write after it is reported by the
        // stream, one before it is in the read.
        let since = Stream::current_event_id();
        // Opened before the first read, so a write after them moves them.
        let mut watches = HashMap::new();
        let snapshot =
            scan_databases(&places, &mut watches).and_then(|scan| load_paths(&places, &scan.paths));
        report_snapshot_fault(&snapshot);
        let progress = Progress::read(&places, &snapshot);
        let now = clock();
        // Read before the figures, so a run recorded between the two moves
        // the mark the next read compares with.
        let hooks_mark = crate::hook_stats::dashboard_mark(&places);
        let feed = Arc::new(Feed {
            current: Mutex::new(Readings {
                version: 1,
                snapshot: Arc::new(snapshot),
                progress: Arc::new(progress),
            }),
            hooks: Mutex::new(Arc::new(crate::hook_stats::dashboard_json_at(&places, now))),
            hooks_minute: AtomicI64::new(now.div_euclid(60)),
            hooks_mark: Mutex::new(hooks_mark),
            clock,
            watches: Mutex::new(watches),
            integrity: Mutex::new(BTreeMap::new()),
            places,
            dirty: AtomicBool::new(false),
            wake: Condvar::new(),
            wake_lock: Mutex::new(()),
            listener: Mutex::new(None),
            stream: Mutex::new(None),
            #[cfg(test)]
            reads: std::sync::atomic::AtomicU64::new(0),
        });
        let weak = Arc::downgrade(&feed);
        let started = Stream::start_since(
            since,
            &[dir.as_path()],
            &[],
            0.1,
            Box::new(move |_| {
                if let Some(feed) = weak.upgrade() {
                    let _guard = feed.wake_lock.lock().expect("no panic holding it");
                    feed.dirty.store(true, Ordering::SeqCst);
                    feed.wake.notify_all();
                }
            }),
        );
        *feed.stream.lock().expect("no panic holding it") = Some(started);
        feed.check_integrity(&[]);
        let reader = feed.clone();
        std::thread::Builder::new()
            .name("builds-lists".into())
            .spawn(move || reader.read_loop())
            .expect("a thread starts");
        feed
    }

    /// Calls <listener> after a changed reading, with whether project lists changed.
    pub fn listen(&self, listener: Listener) {
        *self.listener.lock().expect("no panic holding it") = Some(listener);
    }

    /// The version and what the last read found.
    pub fn current(&self) -> (u64, Arc<Snapshot>) {
        let current = self.current.lock().expect("no panic holding it");
        (current.version, current.snapshot.clone())
    }

    /// The lists and recorded health progress from the same read cycle.
    pub fn health_data(&self) -> (Arc<Snapshot>, Arc<ProgressRead>) {
        let current = self.current.lock().expect("no panic holding it");
        (current.snapshot.clone(), current.progress.clone())
    }

    /// The app build figures' JSON as the last read built it. The same `Arc` comes
    /// back until a read finds the runs changed.
    pub fn hooks(&self) -> Arc<String> {
        self.hooks.lock().expect("no panic holding it").clone()
    }

    /// What the integrity checks found in every store's database, in project
    /// order, as the last check of each found it.
    pub fn integrity(&self) -> Vec<String> {
        self.integrity
            .lock()
            .expect("no panic holding it")
            .values()
            .flat_map(|checked| &checked.found)
            .cloned()
            .collect()
    }

    /// Checks the integrity of each store that was never checked, and of
    /// each whose database is among <moved> or changed since its last check,
    /// once `INTEGRITY_EVERY_SECONDS` have passed since that check; forgets
    /// the stores that are gone. Returns whether any store's findings differ.
    fn check_integrity(&self, moved: &[PathBuf]) -> bool {
        let Ok(stores) = stores(&self.places) else {
            // No store is known to check; the read of the stores names why
            // their folder can't be listed.
            return self.clear_integrity();
        };
        let now = (self.clock)();
        let before = self.integrity.lock().expect("no panic holding it").clone();
        let checked: BTreeMap<String, Checked> = stores
            .iter()
            .map(|store| {
                let owed = moved.contains(&store.database());
                let next = match before.get(&store.project) {
                    Some(last) if !(last.owed || owed) => last.clone(),
                    Some(last) if now - last.at < INTEGRITY_EVERY_SECONDS => Checked {
                        owed: true,
                        ..last.clone()
                    },
                    _ => Checked {
                        found: store.integrity(),
                        at: now,
                        owed: false,
                    },
                };
                (store.project.clone(), next)
            })
            .collect();
        let found = |held: &BTreeMap<String, Checked>| -> Vec<(String, Vec<String>)> {
            held.iter()
                .map(|(project, checked)| (project.clone(), checked.found.clone()))
                .collect()
        };
        let changed = found(&checked) != found(&before);
        *self.integrity.lock().expect("no panic holding it") = checked;
        changed
    }

    fn clear_integrity(&self) -> bool {
        let mut held = self.integrity.lock().expect("no panic holding it");
        let had = !held.is_empty();
        held.clear();
        had
    }

    /// Reads after each burst of events, and at the start of each minute of
    /// the clock, when the hook runs' window moves. After a read it waits
    /// `rest_after` it before reading again for a change.
    fn read_loop(self: Arc<Self>) {
        let mut rested = std::time::Instant::now();
        loop {
            {
                let guard = self.wake_lock.lock().expect("no panic holding it");
                let minute_ends = (self.clock)().rem_euclid(60);
                let _ = self
                    .wake
                    .wait_timeout_while(
                        guard,
                        Duration::from_secs((60 - minute_ends) as u64),
                        |_| !self.dirty.load(Ordering::SeqCst),
                    )
                    .expect("no panic holding it");
            }
            if self.dirty.load(Ordering::SeqCst) {
                // Debouncing: let a burst of writes finish, and the last
                // read's rest end.
                std::thread::sleep(
                    SETTLE.max(rested.saturating_duration_since(std::time::Instant::now())),
                );
                self.dirty.store(false, Ordering::SeqCst);
            }
            let began = std::time::Instant::now();
            self.read();
            #[cfg(test)]
            self.reads.fetch_add(1, Ordering::SeqCst);
            rested = std::time::Instant::now() + rest_after(began.elapsed());
        }
    }

    /// When a database changed, reads the stores whose version moved and the
    /// recorded progress and hook runs again; in a new minute, reads the hook
    /// runs again. When any reading differs, it calls the listener, and it moves
    /// the version when the stores differ.
    fn read(&self) {
        let now = (self.clock)();
        let scan = scan_databases(
            &self.places,
            &mut self.watches.lock().expect("no panic holding it"),
        );
        let new_minute =
            self.hooks_minute.swap(now.div_euclid(60), Ordering::SeqCst) != now.div_euclid(60);
        let (previous, previous_progress) = self.health_data();
        let moved = matches!(&scan, Ok(scan) if !scan.moved.is_empty());
        let update = match &scan {
            Ok(scan) if moved || previous.is_err() => {
                let (read, changed) = reload(&self.places, &scan.paths, &previous);
                changed.then_some(read)
            }
            Ok(_) => None,
            Err(fault) => {
                let read = Err(fault.clone());
                (*previous != read).then_some(read)
            }
        };
        let stores_changed = update.is_some();
        let progress = (moved
            || stores_changed
            || !previous_progress
                .as_ref()
                .as_ref()
                .is_ok_and(Progress::complete))
        .then(|| {
            Progress::read_after(
                &self.places,
                update.as_ref().unwrap_or(&previous),
                scan.as_ref().map_or(&[], |scan| scan.moved.as_slice()),
                previous_progress.as_ref().as_ref().ok(),
            )
        })
        .filter(|read| read != &*previous_progress);
        let mut changed = stores_changed || progress.is_some();
        if changed {
            let mut current = self.current.lock().expect("no panic holding it");
            if let Some(read) = update {
                report_snapshot_fault(&read);
                current.version += 1;
                current.snapshot = Arc::new(read);
            }
            if let Some(read) = progress {
                current.progress = Arc::new(read);
            }
        }
        // The figures count runs of a window that ends now, from records
        // that a commit of other rows leaves as they were.
        let records_moved = moved && {
            let mark = crate::hook_stats::dashboard_mark(&self.places);
            let mut held = self.hooks_mark.lock().expect("no panic holding it");
            let differs = *held != mark;
            *held = mark;
            differs
        };
        if changed || records_moved || new_minute {
            let hooks = crate::hook_stats::dashboard_json_at(&self.places, now);
            changed |= replace_if_changed(&self.hooks, hooks);
        }
        if changed {
            self.tell(stores_changed);
        }
        // After the lists and figures are out: the checks read every page
        // of the database. A read with no database moved still checks a
        // store whose check an earlier change left owed.
        let integrity_changed = match scan {
            Ok(scan) => self.check_integrity(&scan.moved),
            Err(_) => self.clear_integrity(),
        };
        if integrity_changed {
            self.tell(false);
        }
    }

    /// Calls the listener, which says that something the feed serves changed.
    fn tell(&self, stores_changed: bool) {
        if let Some(listener) = &*self.listener.lock().expect("no panic holding it") {
            listener(stores_changed);
        }
    }
}

/// The discovered database paths and those whose watch changed.
struct DatabaseScan {
    paths: Vec<PathBuf>,
    moved: Vec<PathBuf>,
}

/// Reads the database paths and finds the watches that changed since the
/// last scan: added, removed, or moved. Keeps <watches> to the databases
/// there now. When the stores' folder can't be listed, drops
/// the watches and returns the fault for the feed to serve. A watch that can't be
/// opened or read leaves unknown whether its database changed: the log says
/// why, and the database counts as changed, so the feed reads the store again
/// and serves what is wrong with it.
fn scan_databases(
    places: &Places,
    watches: &mut HashMap<PathBuf, crate::db::Watch>,
) -> Result<DatabaseScan, String> {
    let paths = match database_paths(places) {
        Ok(paths) => paths,
        Err(error) => {
            watches.clear();
            return Err(error.text());
        }
    };
    let present: BTreeSet<&Path> = paths
        .iter()
        .map(PathBuf::as_path)
        .filter(|path| path.is_file())
        .collect();
    let mut moved: Vec<PathBuf> = watches
        .extract_if(|path, _| !present.contains(path.as_path()))
        .map(|(path, _)| path)
        .collect();
    for path in present {
        let changed = match watches.get_mut(path) {
            Some(watch) => watch.moved(),
            None => crate::db::Watch::open(path).map(|watch| {
                watches.insert(path.to_path_buf(), watch);
                true
            }),
        };
        match changed {
            Ok(false) => {}
            Ok(true) => moved.push(path.to_path_buf()),
            Err(error) => {
                crate::output::note(format!(
                    "telling whether {} changed: {}",
                    path.display(),
                    error.text()
                ));
                watches.remove(path);
                moved.push(path.to_path_buf());
            }
        }
    }
    Ok(DatabaseScan { paths, moved })
}

fn report_snapshot_fault(snapshot: &Snapshot) {
    if let Err(fault) = snapshot {
        crate::output::note(format!("reading the project lists: {fault}"));
    }
}

/// Puts <read> in <held> when it differs from what <held> holds, and returns
/// whether it did. An unchanged value keeps its `Arc`, which tells the page's
/// streams that nothing changed.
fn replace_if_changed(held: &Mutex<Arc<String>>, read: String) -> bool {
    let mut current = held.lock().expect("no panic holding it");
    if **current == read {
        return false;
    }
    *current = Arc::new(read);
    true
}

/// The worktrees of the running items of every project.
pub fn running_worktrees(snapshot: &Snapshot) -> Vec<String> {
    let Ok(stores) = snapshot.as_deref() else {
        return Vec::new();
    };
    stores
        .iter()
        .filter_map(|loaded| loaded.lists.as_ref().ok())
        .flat_map(|lists| &lists.items)
        .flat_map(|item| item.running.iter().map(|r| r.worktree.clone()))
        .collect()
}

/// The items running in <worktree>, in the order the items are listed.
fn items_in<'a>(
    lists: &'a crate::lists::Lists,
    worktree: &'a str,
) -> impl Iterator<Item = &'a crate::lists::Item> {
    lists
        .items
        .iter()
        .filter(move |item| item.running.iter().any(|r| r.worktree == worktree))
}

/// The items running in <worktree> as its card lists them, in the order the
/// items are listed.
pub fn running_items(
    lists: &crate::lists::Lists,
    worktree: &str,
) -> Vec<super::cards::RunningItem> {
    items_in(lists, worktree)
        .map(|item| super::cards::RunningItem {
            id: item.id.0,
            title: item.title.clone(),
        })
        .collect()
}

/// What the running items of <worktree> wait on that is not met, item by
/// item in list order. Fails when a wait names a record the lists do not
/// hold, or one of another kind.
pub fn running_waits(
    lists: &crate::lists::Lists,
    worktree: &str,
) -> Result<Vec<super::cards::ItemWait>, String> {
    let mut found = Vec::new();
    for item in items_in(lists, worktree) {
        found.extend(item_waits(lists, item)?);
    }
    Ok(found)
}

/// What <item> waits on that is not met, in the order of its waits. Fails
/// when a wait names a record the lists do not hold.
pub fn item_waits(
    lists: &crate::lists::Lists,
    item: &crate::lists::Item,
) -> Result<Vec<super::cards::ItemWait>, String> {
    use super::cards::ItemWait;
    use crate::lists::Wait;
    let missing =
        |id: crate::lists::Id| format!("{} waits on {id}, which the lists do not hold", item.id);
    // The title of the record a wait names: the open one, else the one that
    // closed.
    let closed_title = |id: crate::lists::Id| {
        lists
            .closed_record(id)
            .map(|closed| closed.record.title().to_string())
            .ok_or_else(|| missing(id))
    };
    let mut found: Vec<ItemWait> = Vec::new();
    for wait in crate::lists::derive::unmet_waits(lists, item) {
        found.push(match wait {
            Wait::Question(id) => ItemWait::Answer {
                id: id.0,
                title: match lists.question(*id) {
                    Some(question) => question.title.clone(),
                    None => closed_title(*id)?,
                },
            },
            Wait::Item(id) => match (lists.item(*id), lists.closed_record(*id)) {
                (Some(other), _) => ItemWait::Item {
                    id: id.0,
                    title: other.title.clone(),
                    state: crate::lists::derive::item_state(lists, other).label(),
                },
                (None, Some(closed)) => ItemWait::Item {
                    id: id.0,
                    title: closed.record.title().to_string(),
                    state: closed.how.label(),
                },
                (None, None) => return Err(missing(*id)),
            },
            Wait::Foreign { project, item: on } => {
                ItemWait::ForeignItem(lists.foreign_item_read(project, *on).clone())
            }
            Wait::Condition { text, until } => ItemWait::Condition {
                text: text.clone(),
                until: *until,
            },
        });
    }
    Ok(found)
}

/// What the waits of <item>, which a worktree keeps, stand at as its card
/// says them.
pub fn kept_card(
    lists: &crate::lists::Lists,
    item: &crate::lists::Item,
) -> Result<super::cards::KeptCard, String> {
    use super::cards::KeptCard;
    let open = item_waits(lists, item)?;
    Ok(if open.is_empty() {
        KeptCard::None
    } else {
        KeptCard::Open(open)
    })
}

/// The repo that holds <lists>'s design files: the one repo its design
/// places' globs name. None when no repo has design places; fails when
/// several do, since the Designs page draws one repo's boards.
pub fn design_repo(lists: &crate::lists::Lists) -> crate::fail::Result<Option<&str>> {
    let repos: Vec<&str> = lists
        .design_places
        .iter()
        .filter(|(_, globs)| !globs.is_empty())
        .map(|(repo, _)| repo.as_str())
        .collect();
    match repos[..] {
        [] => Ok(None),
        [repo] => Ok(Some(repo)),
        _ => crate::fail!(
            "project {} keeps design files in {} repos ({}), and the Designs page draws the boards of one",
            lists.project,
            repos.len(),
            repos.join(", ")
        ),
    }
}

/// The repo that holds project <project>'s design files, as `design_repo`
/// finds it, with that repo's globs; None when the lists hold no such
/// project. A snapshot or project read failure returns the error.
pub fn project_design_repo(
    snapshot: &Snapshot,
    project: &str,
) -> Option<crate::fail::Result<Option<(String, Globs)>>> {
    let stores = match snapshot {
        Ok(stores) => stores,
        Err(fault) => return Some(Err(crate::fail::Fail::Message(fault.clone()))),
    };
    let loaded = stores.iter().find(|loaded| loaded.project == project)?;
    Some(match &loaded.lists {
        Ok(lists) => design_repo(lists)
            .map(|repo| repo.map(|repo| (repo.to_string(), Globs::of(lists, repo)))),
        Err(fault) => Err(crate::fail::Fail::Message(fault.clone())),
    })
}

/// What the page reads: one lists JSON per project, in project order. No
/// project, or a store that fails its check, is that project's `error`.
/// <claims> answers for a running item's worktree. <running> are the Claude
/// Code sessions that run, None until the daemon has read the processes.
pub fn compose(
    snapshot: &Snapshot,
    claims: &dyn Fn(&str) -> ClaimFacts,
    running: Option<&[crate::claude_sessions::Running]>,
) -> Vec<Composed> {
    match snapshot.as_deref() {
        Ok([]) => vec![Composed::of(
            View::failed(
                "",
                0,
                "there are no lists; `builds lists init <project>` makes them".to_string(),
            ),
            false,
            false,
        )],
        Ok(stores) => stores
            .iter()
            .map(|loaded| {
                let designs = loaded
                    .lists
                    .as_ref()
                    .is_ok_and(|lists| !matches!(design_repo(lists), Ok(None)));
                Composed::of(
                    compose_view(loaded, claims),
                    designs,
                    no_coordinator(loaded, running),
                )
            })
            .collect(),
        Err(fault) => vec![Composed::of(
            View::failed("", 0, fault.clone()),
            false,
            false,
        )],
    }
}

/// Whether the project of <loaded> has work for a coordinator and no
/// coordinator listens while the Claude Code sessions <running> run. Until
/// the daemon has read the processes (<running> is None) it cannot tell
/// whether a coordinator's session runs, and the page says that the daemon
/// has not read them; a store that fails its check shows its error.
fn no_coordinator(loaded: &Loaded, running: Option<&[crate::claude_sessions::Running]>) -> bool {
    match (&loaded.lists, running) {
        (Ok(lists), Some(running)) => crate::coordinator::missing(lists, running),
        (Err(_), _) | (_, None) => false,
    }
}

/// The lists JSON of every project, as the page and `/api/lists` have it.
#[derive(serde::Serialize, serde::Deserialize)]
pub struct Served {
    pub projects: Vec<Composed>,
}

/// One project's lists JSON: the view `lists show --json` prints, and the
/// running work the Work tab lists (board.rs), which needs the claim facts
/// only the daemon has.
#[derive(serde::Serialize, serde::Deserialize)]
pub struct Composed {
    #[serde(flatten)]
    pub view: View,
    pub works: Vec<super::board::Work>,
    pub board: super::board::Board,
    /// Whether the project has a Designs page: a repo holds its design files.
    /// A project whose design files are in several repos has one too, which
    /// says why it draws none (`design_repo`).
    pub has_designs: bool,
}

impl Composed {
    fn of(view: View, has_designs: bool, no_coordinator: bool) -> Composed {
        let works = super::board::works(&view);
        let board = super::board::board(&view, no_coordinator);
        Composed {
            view,
            works,
            board,
            has_designs,
        }
    }
}

fn compose_view(loaded: &Loaded, claims: &dyn Fn(&str) -> ClaimFacts) -> View {
    match &loaded.lists {
        Err(fault) => View::failed(&loaded.project, 0, fault.clone()),
        Ok(lists) => {
            let mut view = match View::build(lists) {
                Ok(view) => view,
                Err(fault) => return View::failed(&loaded.project, lists.version, fault.text()),
            };
            for item in &mut view.items {
                for running in &mut item.running {
                    running.claim = Some(claims(&running.worktree));
                }
            }
            view
        }
    }
}

/// Notifies the dashboard when a feed changes, with whether the stores moved.
type Listener = Box<dyn Fn(bool) + Send + Sync>;

#[cfg(test)]
#[path = "lists_tests.rs"]
mod tests;
