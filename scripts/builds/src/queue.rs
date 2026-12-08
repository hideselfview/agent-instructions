//! The line for a repo's app locks in a lane: <root>/<repo>/app.queue for the
//! mac lane, app-android.queue for the android lane (lane.rs). Each lane has
//! its own locks, one per app checkout, and one line for all of them.
//!
//! `order` names one ticket per line, next first. The holders' tickets stay in
//! it, and a ticket's name says the cores its build's first step books and
//! ends in where its build may run (`<pid>-<n>-<cores>-here|anywhere`,
//! `lock::Where`). A waiter may take a lock
//! when a free checkout it may use is left once each waiter ahead of it has
//! taken one (`may_go`): a ticket whose pid is in the record beside a held
//! lock has taken its checkout already. A waiter that may use only a checkout
//! an earlier waiter cannot use goes ahead of that waiter; two that may use
//! the same checkouts go in the order they came.
//! Every change to it happens under a short guard lock, `.next`. A ticket is a
//! file named `<pid>-<n>-<cores>-<where>` (n counts that process's tickets),
//! held locked by its owner and holding nothing else: the name carries the
//! pid.
//!
//! A waiter first takes out every ticket whose process is gone, before it
//! reads any name (`drop_gone`), and counts a live ticket whose name it cannot
//! read (one of another builds) as a build that may take any checkout.
//!
//! A waiter blocks, in a thread inside `flock` for each, on the
//! tickets of every other entry (one of those leaving frees a lock or a place
//! for it). A build that takes a lock signals the waiters to read the locks
//! and its record again. Getting a ticket's lock
//! means the ticket's owner is gone, so the waiter takes the entry out of the
//! order and looks again: a waiter that dies in line never lets anyone past
//! the holders. SIGUSR1 means the order changed:
//! the waiter's own thread waits in a kqueue for that signal and for its
//! blocked threads, registered before it first reads the order, so a signal
//! is counted whether or not the waiter is blocked at that moment (a lost
//! signal would leave a waiter on the wrong ticket, and a reordering can turn
//! that into a cycle of waiters). The waiter then reads the order again and
//! starts a thread on the new predecessor; a thread left on the old one gives
//! any ticket it gets back at once, and ends when that ticket frees.
//!
//! `builds queue <repo>` shows each lane's checkouts, who holds each, why
//! builds added or removed one (lane_size.rs), and the lane's line;
//! `builds queue <repo> top <pid>`
//! moves a waiter to right behind the holder, and `builds takeover <repo>
//! [<pid>]` stops the holder's build and puts a waiter ahead of it (lock.rs);
//! a pid names its lane, and `--lane` names it when there is no pid.

use std::collections::BTreeMap;
use std::fs::File;
use std::os::fd::{AsFd, BorrowedFd};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use crate::fail;
use crate::fail::{Context, Result};
use crate::lane::{AddedBy, Lane};
use crate::lock::Where;
use crate::lock_wake::{Shared, Wake};
use crate::places::Places;
use crate::procs::{self, Processes};
use crate::text::local_minute;

/// How many tickets this process has made.
static TICKETS: AtomicU64 = AtomicU64::new(0);

/// SIGUSR1 reaches the waiter through its kqueue only: ignored, and blocked
/// in the thread that waits. `run_in_group` resets both in what it starts.
pub fn route_repoint_signal() {
    unsafe {
        libc::signal(libc::SIGUSR1, libc::SIG_IGN);
        let mut set = std::mem::zeroed::<libc::sigset_t>();
        libc::sigemptyset(&mut set);
        libc::sigaddset(&mut set, libc::SIGUSR1);
        libc::pthread_sigmask(libc::SIG_BLOCK, &set, std::ptr::null_mut());
    }
}

/// The pid in a ticket's name.
pub fn pid_of(ticket: &str) -> Option<i32> {
    ticket.split_once('-')?.0.parse().ok()
}

/// Which checkouts the build behind <ticket> may take: the last word of its
/// name (`<pid>-<n>-<cores>-<where>`).
pub fn allowed_of(ticket: &str) -> Result<Where> {
    match ticket.splitn(4, '-').nth(3).and_then(Where::parse) {
        Some(allowed) => Ok(allowed),
        None => fail!(
            "{ticket} is no ticket of this builds: its name does not end in where it may build"
        ),
    }
}

/// The cores that the first step of the build behind <ticket> books, which
/// the build needs free on the host of the checkout it takes: the third word
/// of its name (`<pid>-<n>-<cores>-<where>`).
pub fn cores_of(ticket: &str) -> Result<u32> {
    match ticket.split('-').nth(2).map(str::parse) {
        Some(Ok(cores)) => Ok(cores),
        _ => fail!(
            "{ticket} is no ticket of this builds: its name does not say the cores its build's first step books"
        ),
    }
}

fn where_for_waiter(name: &str) -> Where {
    allowed_of(name).unwrap_or_else(|_| {
        crate::output::note(format!(
            "{name} is no ticket of this builds, so builds waits behind it as behind any build"
        ));
        Where::Anywhere
    })
}

/// What the lane's locks say: the checkouts of its shared pool (those no
/// agent owns, app_owner.rs), those no build holds, and the processes of the
/// builds that hold the others, with the processes of the builds that hold
/// an agent's checkout.
struct Locks {
    entries: Vec<String>,
    free: Vec<String>,
    /// The checkouts that agents own and no build holds: a build with no
    /// checkout of its own takes one when the pool has none free.
    lendable: Vec<String>,
    held: BTreeMap<String, Option<i32>>,
    owned_holders: Vec<i32>,
}

impl Locks {
    /// Every process that holds a lock of the lane, in the pool or not.
    fn holders(&self) -> Vec<i32> {
        self.held
            .values()
            .copied()
            .flatten()
            .chain(self.owned_holders.iter().copied())
            .collect()
    }

    fn holder_wait(&self, entry: &str) -> AppWait {
        self.held[entry].map_or_else(
            || AppWait::HeldCheckout(entry.to_string()),
            AppWait::Process,
        )
    }
}

fn push_wait(blockers: &mut Vec<AppWait>, wait: AppWait) {
    if !blockers.contains(&wait) {
        blockers.push(wait);
    }
}

/// The room left for the next ticket after accounting for earlier waiters.
struct Admission {
    free_here: usize,
    free_hosts: usize,
    /// The free checkouts on each host that has one.
    free_on: BTreeMap<String, usize>,
    here: usize,
    anywhere: usize,
    /// The earlier waiters that chose each host.
    on: BTreeMap<String, usize>,
    holders: Vec<i32>,
}

struct Waiter {
    pid: Option<i32>,
    allowed: Where,
}

impl Admission {
    fn read(locks: &Locks) -> Self {
        let free: Vec<&String> = locks.free.iter().chain(&locks.lendable).collect();
        let free_here = free
            .iter()
            .filter(|entry| Where::Here.allows(entry))
            .count();
        let mut free_on = BTreeMap::new();
        for entry in &free {
            if crate::app_remote::split(entry).is_some() {
                *free_on
                    .entry(crate::app_remote::host_of(entry).to_string())
                    .or_insert(0) += 1;
            }
        }
        Self {
            free_here,
            free_hosts: free.len() - free_here,
            free_on,
            here: 0,
            anywhere: 0,
            on: BTreeMap::new(),
            holders: locks.holders(),
        }
    }

    fn waiter(&self, ticket: &str) -> Option<Waiter> {
        let pid = pid_of(ticket);
        if pid.is_some_and(|pid| self.holders.contains(&pid)) {
            return None;
        }
        Some(Waiter {
            pid,
            allowed: where_for_waiter(ticket),
        })
    }

    fn admits(&self, locks: &Locks, allowed: &Where) -> bool {
        // With no checkout the build can use, let checkout selection say so.
        if !locks.entries.iter().any(|entry| allowed.allows(entry)) {
            return true;
        }
        let left_here = self.free_here.saturating_sub(self.here);
        match allowed {
            Where::Here => left_here > self.anywhere,
            Where::Anywhere => {
                let chosen: usize = self.on.values().sum();
                left_here + self.free_hosts.saturating_sub(chosen) > self.anywhere
            }
            Where::On(host) => {
                let free = self.free_on.get(host).copied().unwrap_or(0);
                let taken = self.on.get(host).copied().unwrap_or(0);
                free.saturating_sub(taken) > self.anywhere
            }
        }
    }

    fn count(&mut self, allowed: &Where) {
        match allowed {
            Where::Here => self.here += 1,
            Where::Anywhere => self.anywhere += 1,
            Where::On(host) => *self.on.entry(host.clone()).or_insert(0) += 1,
        }
    }
}

/// What has to change for an app build to move in its queue.
#[derive(Debug, PartialEq, Eq)]
pub enum AppWait {
    Process(i32),
    HeldCheckout(String),
}

/// A build that waits for the checkout its agent owns, as its record says
/// (`Queue::owned_waits`).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct OwnedWaiter {
    pub pid: i32,
    pub checkout: String,
    /// The cores its first step books.
    pub cores: u32,
}

/// The record that a build waits for the checkout its agent owns; dropping it
/// removes the record.
pub struct OwnedWait {
    file: PathBuf,
}

impl Drop for OwnedWait {
    fn drop(&mut self) {
        if let Err(error) = crate::whole_file::remove_if_present(&self.file) {
            crate::output::note(format!(
                "could not remove {}: {}",
                self.file.display(),
                error.text()
            ));
        }
    }
}

/// One ticket of this process. Dropping it closes this process's descriptor.
pub struct Ticket {
    pub name: String,
    lock: File,
}

impl Ticket {
    fn locked(name: String, path: &Path) -> Result<Self> {
        let lock = crate::flock::lock_creating(path, libc::LOCK_EX)?;
        Ok(Self { name, lock })
    }
}

impl AsFd for Ticket {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.lock.as_fd()
    }
}

/// <repo>'s queue folder for a lane, and the file naming the lane's app
/// checkouts, which says how many hold the lane's locks at once.
#[derive(Clone)]
pub struct Queue {
    dir: PathBuf,
    checkouts_file: PathBuf,
    /// The lane's record of the checkouts that agents own (app_owner.rs).
    owners_file: PathBuf,
    /// Claude Code's records of its running sessions, which say which owners
    /// live.
    sessions: PathBuf,
    /// The lane's locks, one file per app checkout.
    locks_dir: PathBuf,
}

/// The guard lock, held until dropped. It is not passed to processes this one
/// starts. Every change to the order, and every change to the lane's set of
/// app checkouts and every take of one of its locks, happens under it.
pub struct Guard {
    _lock: File,
}

/// Takes the lock on <path>, creating the file and its folder when they are
/// missing, and waits until no other process holds it.
pub fn guard_at(path: &Path) -> Result<Guard> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).context(|| format!("creating {}", dir.display()))?;
    }
    let lock = crate::flock::lock_creating(path, libc::LOCK_EX)?;
    Ok(Guard { _lock: lock })
}

/// What a wait watches and does at each change (`wait_for_turn_watching`):
/// the folders, and the check that runs before each read of the line.
type Watching<'a> = (&'a [PathBuf], &'a mut dyn FnMut() -> Result<()>);

impl Queue {
    pub fn of(places: &Places, repo: &str, lane: Lane) -> Queue {
        Queue::in_repo_dir(&places.root.join(repo), places.claude_sessions(), lane)
    }

    pub fn in_repo_dir(repo_dir: &Path, sessions: PathBuf, lane: Lane) -> Queue {
        Queue {
            dir: repo_dir.join(lane.queue_dir_name()),
            checkouts_file: repo_dir.join(lane.checkouts_file_name()),
            owners_file: repo_dir.join(lane.owners_file_name()),
            sessions,
            locks_dir: repo_dir.join(lane.locks_dir_name()),
        }
    }

    fn lock_path(&self, checkout: &str) -> PathBuf {
        self.locks_dir.join(checkout)
    }

    /// The names of the lane's app checkouts, in the order recorded; none
    /// when the lane has no set yet.
    fn entries(&self) -> Result<Vec<String>> {
        let text = match std::fs::read_to_string(&self.checkouts_file) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(error) => fail!("reading {}: {error}", self.checkouts_file.display()),
        };
        Ok(crate::lane::parse_set(&text)?
            .into_iter()
            .map(crate::lane::AppCheckout::into_entry)
            .collect())
    }

    /// The lane's pool: its app checkouts that no agent owns, those among
    /// them that no build holds, and the pid in the record beside each lock a
    /// build holds: the processes whose tickets have taken a checkout
    /// already. A checkout an agent owns is no place for a waiter to take, so
    /// it counts only for the pid of the build that holds it.
    fn locks(&self) -> Result<Locks> {
        let owners = crate::app_owner::read_file(&self.owners_file, &self.sessions)?;
        let (mut entries, mut free, mut lendable, mut held, mut owned_holders) = (
            Vec::new(),
            Vec::new(),
            Vec::new(),
            BTreeMap::new(),
            Vec::new(),
        );
        for entry in self.entries()? {
            let reserved = owners.reserves(&entry);
            if crate::flock::is_held(&self.lock_path(&entry))? {
                let record = crate::places::run_file_in(&self.locks_dir, &entry);
                let holder = crate::holder_run::HolderRun::read(&record)?.map(|run| run.pid);
                if reserved {
                    owned_holders.extend(holder);
                } else {
                    held.insert(entry.clone(), holder);
                }
            } else if reserved {
                lendable.push(entry.clone());
            } else {
                free.push(entry.clone());
            }
            if !reserved {
                entries.push(entry);
            }
        }
        Ok(Locks {
            entries,
            free,
            lendable,
            held,
            owned_holders,
        })
    }

    /// Where a waiter moved to the top goes: in front of the first ticket
    /// of <order> whose build holds no lock, so with a lock free it is the
    /// first that may take it.
    fn first_waiter(order: &[String], holders: &[i32]) -> usize {
        order
            .iter()
            .position(|name| !pid_of(name).is_some_and(|pid| holders.contains(&pid)))
            .unwrap_or(order.len())
    }

    /// How many app checkouts the lane has, those an agent owns included.
    pub fn lane_size(&self) -> Result<usize> {
        Ok(self.entries()?.len())
    }

    /// How many app checkouts the lane's pool has.
    pub fn pool_size(&self) -> Result<usize> {
        Ok(self.locks()?.entries.len())
    }

    /// How many of the tickets in line ask the pool for a checkout: all but
    /// those whose builds hold a checkout an agent owns.
    pub fn pool_tickets(&self) -> Result<usize> {
        let owned_holders = self.locks()?.owned_holders;
        Ok(self
            .order()?
            .iter()
            .filter(|name| !pid_of(name).is_some_and(|pid| owned_holders.contains(&pid)))
            .count())
    }

    #[cfg(all(test, target_os = "macos"))]
    pub(crate) fn dir_for_tests(&self) -> &Path {
        &self.dir
    }

    pub(crate) fn ticket_path(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    pub fn guard(&self) -> Result<Guard> {
        guard_in(&self.dir)
    }

    /// The tickets in line, next first. A write replaces the file whole, so a
    /// read without the guard sees one order or the other.
    pub fn order(&self) -> Result<Vec<String>> {
        order_in(&self.dir)
    }

    pub(crate) fn line_file(path: &Path) -> Result<Option<Vec<String>>> {
        match std::fs::read_to_string(path) {
            Ok(text) => Ok(Some(text.lines().map(str::to_string).collect())),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => fail!("reading {}: {error}", path.display()),
        }
    }

    fn write_order(&self, order: &[String]) -> Result<()> {
        write_order_in(&self.dir, order)
    }

    /// Each build that waits, next first, with where it may build: each
    /// ticket whose build holds no lock, then each build that waits for the
    /// checkout its agent owns, which has no ticket. A ticket that no process
    /// holds locked belongs to a build that ended, and is no waiter.
    pub fn waiting(&self) -> Result<Vec<(i32, Where)>> {
        let holders = self.locks()?.holders();
        let mut waiting = Vec::new();
        for name in self.order()? {
            let Some(pid) = pid_of(&name) else {
                crate::output::note(format!(
                    "{name} is no ticket of this builds: its name has no process, so builds lists no waiter for it"
                ));
                continue;
            };
            if !holders.contains(&pid) && crate::flock::is_held(&self.ticket_path(&name))? {
                waiting.push((pid, where_for_waiter(&name)));
            }
        }
        for waiter in self.owned_waits()? {
            if !holders.contains(&waiter.pid) {
                waiting.push((
                    waiter.pid,
                    Where::on_host(crate::app_remote::host_of(&waiter.checkout)),
                ));
            }
        }
        Ok(waiting)
    }

    /// Takes out of the line each ticket that no process holds locked: its
    /// build ended, and each ticket is made and put in line under the guard
    /// the caller holds, so a ticket in line that nothing holds is never one
    /// being made. Returns how many it took out; the builds in line read the
    /// line again when it is more than none (`repoint`).
    pub fn drop_gone(&self) -> Result<usize> {
        let order = self.order()?;
        let mut gone = Vec::new();
        for name in &order {
            if !crate::flock::is_held(&self.ticket_path(name))? {
                gone.push(name.clone());
            }
        }
        if gone.is_empty() {
            return Ok(0);
        }
        let kept: Vec<String> = order
            .into_iter()
            .filter(|name| !gone.contains(name))
            .collect();
        self.write_order(&kept)?;
        for name in &gone {
            self.unlink(name)?;
        }
        Ok(gone.len())
    }

    fn checkout_wait_file(&self, ticket: &str) -> PathBuf {
        checkout_wait_file_in(&self.dir, ticket)
    }

    /// The checkouts the build tried after its ticket passed the queue.
    pub fn record_checkout_wait(&self, ticket: &str, entries: &[String]) -> Result<()> {
        crate::whole_file::write(&self.checkout_wait_file(ticket), entries.join("\n"))
    }

    fn checkout_wait(&self, ticket: &str) -> Result<Option<Vec<String>>> {
        Self::line_file(&self.checkout_wait_file(ticket))
    }

    fn owned_wait_file(&self, pid: u32, number: u64) -> PathBuf {
        self.dir.join(format!(".{pid}-{number}.owned"))
    }

    /// Records that this process's build, whose first step books <cores>,
    /// waits for <checkout>, which its agent owns, until the value returned
    /// drops. Such a build has no ticket, so this is how `builds queue` and
    /// the cores a starting step leaves (lane_demand.rs `queued`) see it.
    pub fn record_owned_wait(&self, checkout: &str, cores: u32) -> Result<OwnedWait> {
        let number = TICKETS.fetch_add(1, Ordering::SeqCst) + 1;
        let file = self.owned_wait_file(std::process::id(), number);
        crate::whole_file::write(&file, format!("{checkout}\t{cores}"))?;
        Ok(OwnedWait { file })
    }

    /// The builds that wait for the checkout their agent owns. A record of a
    /// process that is gone names no wait, and is removed.
    pub fn owned_waits(&self) -> Result<Vec<OwnedWaiter>> {
        let mut found = Vec::new();
        for (path, stem) in owned_wait_records_in(&self.dir)? {
            let Some(pid) = pid_of(&stem) else {
                fail!("{} is no record of a build's wait", path.display());
            };
            if !procs::runs(pid) {
                crate::whole_file::remove_if_present(&path)?;
                continue;
            }
            let text =
                std::fs::read_to_string(&path).context(|| format!("reading {}", path.display()))?;
            let Some((checkout, Ok(cores))) = text
                .split_once('\t')
                .map(|(checkout, cores)| (checkout, cores.parse()))
            else {
                fail!(
                    "{} is no record of a build's wait: it does not hold a checkout and the cores its first step books",
                    path.display()
                );
            };
            found.push(OwnedWaiter {
                pid,
                checkout: checkout.to_string(),
                cores,
            });
        }
        found.sort();
        Ok(found)
    }

    /// Each live waiter's blockers. The queue decides admission. After it
    /// admits a build, checkout selection records which locks it tried.
    pub fn app_waits(&self) -> Result<Vec<(i32, Vec<AppWait>)>> {
        let order = self.order()?;
        let locks = self.locks()?;
        let mut admission = Admission::read(&locks);
        let (mut last_here, mut last_host) = (None, None);
        let mut waiting = Vec::new();
        for ticket in order {
            let Some(waiter) = admission.waiter(&ticket) else {
                continue;
            };
            let Waiter { pid, allowed } = waiter;
            let admitted = admission.admits(&locks, &allowed);
            if let Some(pid) = pid
                && crate::flock::is_held(&self.ticket_path(&ticket))?
            {
                let mut blockers = Vec::new();
                if let Some(entries) = self.checkout_wait(&ticket)? {
                    if entries.iter().all(|entry| locks.held.contains_key(entry)) {
                        blockers.extend(entries.iter().map(|entry| locks.holder_wait(entry)));
                    }
                } else if !admitted {
                    for entry in locks.entries.iter().filter(|entry| allowed.allows(entry)) {
                        let prior = if Where::Here.allows(entry) {
                            last_here
                        } else {
                            last_host
                        };
                        if let Some(pid) = prior {
                            push_wait(&mut blockers, AppWait::Process(pid));
                        }
                        if locks.held.contains_key(entry) {
                            push_wait(&mut blockers, locks.holder_wait(entry));
                        }
                    }
                }
                waiting.push((pid, blockers));
            }
            if allowed != Where::Here {
                last_host = pid;
            }
            if allowed == Where::Here || !admitted || admission.admits(&locks, &Where::Here) {
                last_here = pid;
            }
            admission.count(&allowed);
        }
        Ok(waiting)
    }

    /// Makes this process's next ticket, for a build that may take a
    /// checkout <allowed> and whose first step books <cores>, locked, and
    /// puts it last in line; returns it with how many were in line before it.
    #[cfg(test)]
    pub fn join(&self, allowed: Where, cores: u32) -> Result<(Ticket, usize)> {
        self.join_at(allowed, cores, false)
    }

    /// `join`, with the ticket put first among those whose builds hold no
    /// lock when <first> is true: it goes in front of every waiter, so it is
    /// the first that may take a lock. Returns it with how many tickets are
    /// in front of it.
    pub fn join_at(&self, allowed: Where, cores: u32, first: bool) -> Result<(Ticket, usize)> {
        let _guard = self.guard()?;
        self.drop_gone()?;
        let mut order = self.order()?;
        let ticket = self.new_ticket(allowed, cores)?;
        let at = if first {
            let holders = self.locks()?.holders();
            Queue::first_waiter(&order, &holders)
        } else {
            order.len()
        };
        order.insert(at, ticket.name.clone());
        self.write_order(&order)?;
        Ok((ticket, at))
    }

    /// A fresh ticket, locked, not yet in the order. Needs the guard.
    fn new_ticket(&self, allowed: Where, cores: u32) -> Result<Ticket> {
        let number = TICKETS.fetch_add(1, Ordering::SeqCst) + 1;
        let name = format!("{}-{number}-{cores}-{}", std::process::id(), allowed.word());
        let path = self.ticket_path(&name);
        Ticket::locked(name, &path)
    }

    /// Gives <old> up for a new ticket that takes its place in line; <old>'s
    /// descriptor is the caller's to close.
    pub fn reissue(&self, old: &Ticket) -> Result<Ticket> {
        let _guard = self.guard()?;
        let new = self.new_ticket(allowed_of(&old.name)?, cores_of(&old.name)?)?;
        let mut order = self.order()?;
        match order.iter_mut().find(|name| **name == old.name) {
            Some(entry) => *entry = new.name.clone(),
            None => fail!("{} is not in the queue", old.name),
        }
        self.write_order(&order)?;
        self.unlink(&old.name)?;
        Ok(new)
    }

    fn unlink(&self, name: &str) -> Result<()> {
        unlink_in(&self.dir, name)
    }

    /// Takes <name> out of the order and removes its file: its owner is gone,
    /// or leaves the queue and will not join it again.
    pub fn drop_ticket(&self, name: &str) -> Result<()> {
        let _guard = self.guard()?;
        let mut order = self.order()?;
        if order.iter().any(|entry| entry == name) {
            order.retain(|entry| entry != name);
            self.write_order(&order)?;
        }
        self.unlink(name)
    }

    /// Whether the build behind <mine>, with the tickets <ahead> in front of
    /// it, may take a lock now: a free checkout it may use is left once each
    /// earlier waiter has taken one. A ticket whose owner holds a lock (its
    /// pid is in the record beside a held lock) has taken its checkout
    /// already, so only the other tickets ahead take one of the free ones.
    /// A ticket takes what its own where allows, and the tickets that may
    /// take any checkout are counted as taking the ones <mine> needs.
    fn may_go(&self, mine: &str, ahead: &[String]) -> Result<bool> {
        self.admits_behind(&allowed_of(mine)?, ahead)
    }

    /// Whether a build with no place in the line, which may use the
    /// checkouts <allowed> lets in, finds a free one left once every waiter
    /// in the line has taken one (`may_go`): only then does it take a free
    /// checkout of the pool, so it goes ahead of no waiter. The caller holds
    /// the guard.
    pub fn leaves_free(&self, allowed: &Where) -> Result<bool> {
        self.admits_behind(allowed, &self.order()?)
    }

    /// Whether a build that may use what <allowed> lets in finds a free
    /// checkout once each waiter among <ahead> has taken one.
    fn admits_behind(&self, allowed: &Where, ahead: &[String]) -> Result<bool> {
        let locks = self.locks()?;
        let mut admission = Admission::read(&locks);
        for name in ahead {
            if let Some(waiter) = admission.waiter(name) {
                admission.count(&waiter.allowed);
            }
        }
        Ok(admission.admits(&locks, allowed))
    }

    /// Waits until a free checkout <mine> may use is left once the tickets
    /// ahead of it have taken theirs (`may_go`). Fails once this process got
    /// a stop signal (lock.rs `refuse_when_stopped`).
    /// A lane's reads take a state use for each round (install_gate.rs
    /// `while_queued`), as <queued> says, which ends before it waits.
    pub fn wait_for_turn(&self, mine: &str, queued: &crate::install_gate::Queued) -> Result<()> {
        self.wait_for_turn_with(mine, queued, None, || {})
    }

    /// `wait_for_turn` that also calls <check> before each read of the order,
    /// and so each time something in the folders <watching> changed: where
    /// builds changes what a waiting build looks for, such as the room for
    /// another checkout (a build's cores freed, a cleanup's disk). <check>
    /// runs before the order is read, so what it changes in the set or the
    /// line is read at once.
    pub fn wait_for_turn_watching(
        &self,
        mine: &str,
        queued: &crate::install_gate::Queued,
        watching: &[PathBuf],
        mut check: impl FnMut() -> Result<()>,
    ) -> Result<()> {
        self.wait_for_turn_with(mine, queued, Some((watching, &mut check)), || {})
    }

    /// `wait_for_turn`, calling <after_read> once the order is read and the
    /// waits on the tickets ahead started, before the process waits for an
    /// event: where a signal must not be lost.
    fn wait_for_turn_with(
        &self,
        mine: &str,
        queued: &crate::install_gate::Queued,
        mut watching: Option<Watching>,
        mut after_read: impl FnMut(),
    ) -> Result<()> {
        route_repoint_signal();
        // Before the first read: a signal sent for a change this read
        // misses is counted from here on.
        let wake = Wake::new(libc::SIGUSR1)?;
        // Kept open for the whole wait: a descriptor's close ends its watch.
        let mut _folders = Vec::new();
        if let Some((folders, _)) = &watching {
            for folder in *folders {
                _folders.push(wake.watch_folder(folder)?);
            }
        }
        let shared = Arc::new(Mutex::new(Shared {
            current: std::collections::HashSet::new(),
            open: true,
        }));
        let mut generation = 0;
        // The tickets being waited on, each with the wait that started on it.
        let mut waiting: Vec<(u64, String)> = Vec::new();
        let result = (|| -> Result<()> {
            loop {
                crate::lock::refuse_when_stopped(&format!(
                    "waited for its turn in {}",
                    self.dir.display()
                ))?;
                if let Some((_, check)) = watching.as_mut() {
                    check()?;
                }
                let round = queued.round()?;
                let order = self.order()?;
                let Some(at) = order.iter().position(|name| name == mine) else {
                    fail!(
                        "{mine} is no longer in {}",
                        self.dir.join("order").display()
                    );
                };
                if self.may_go(mine, &order[..at])? {
                    return Ok(());
                }
                // Every other ticket: one leaving, a holder's or a waiter's
                // that died, changes what is left for this one.
                let ahead: Vec<&String> = order.iter().filter(|name| *name != mine).collect();
                waiting.retain(|(started, name)| {
                    let keep = ahead.contains(&name);
                    if !keep {
                        shared
                            .lock()
                            .expect("no panic holding it")
                            .current
                            .remove(started);
                    }
                    keep
                });
                for name in ahead {
                    if waiting.iter().all(|(_, waited)| waited != name) {
                        generation += 1;
                        shared
                            .lock()
                            .expect("no panic holding it")
                            .current
                            .insert(generation);
                        wake.block_on(
                            self.ticket_path(name),
                            generation,
                            libc::LOCK_EX,
                            shared.clone(),
                        )?;
                        waiting.push((generation, name.clone()));
                    }
                }
                after_read();
                drop(round);
                if wake.wait()?.ready {
                    while let Some((from, locked)) = wake.message() {
                        let Some(found) = waiting.iter().position(|(started, _)| *started == from)
                        else {
                            // A wait on a ticket since given up: dropping
                            // <locked> lets the ticket go.
                            continue;
                        };
                        let (started, name) = waiting.remove(found);
                        shared
                            .lock()
                            .expect("no panic holding it")
                            .current
                            .remove(&started);
                        match locked {
                            // The ticket stays locked until it is out of the
                            // order.
                            Ok(_ticket) => self.drop_ticket(&name)?,
                            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                                self.drop_ticket(&name)?;
                            }
                            Err(error) => {
                                fail!("waiting on {}: {error}", self.ticket_path(&name).display())
                            }
                        }
                    }
                }
            }
        })();
        // No thread of this wait reports from here on; what was reported and
        // not read is let go.
        wake.end(&shared);
        result
    }

    /// Moves the ticket of <pid> to right behind the builds that hold a
    /// lock.
    pub fn move_to_top(&self, pid: i32) -> Result<()> {
        let _guard = self.guard()?;
        let holders = self.locks()?.holders();
        let mut order = self.order()?;
        let Some(at) = order.iter().position(|name| pid_of(name) == Some(pid)) else {
            fail!("{pid} is not in the queue");
        };
        if holders.contains(&pid) {
            fail!("{pid} holds a lock");
        }
        let name = order.remove(at);
        order.insert(Queue::first_waiter(&order, &holders), name);
        self.write_order(&order)
    }
}

/// Sends <signal> to each of <pids> that is a `builds` process, not this one.
fn signal_all(pids: &[i32], signal: libc::c_int) -> Result<()> {
    let processes = Processes::read()?;
    for pid in pids {
        if *pid != std::process::id() as i32 && processes.is_builds(*pid) {
            unsafe { libc::kill(*pid, signal) };
        }
    }
    Ok(())
}

fn pids_in(order: &[String]) -> Vec<i32> {
    order.iter().filter_map(|name| pid_of(name)).collect()
}

fn check_repo(places: &Places, repo: &str, lane: Lane) -> Result<()> {
    if repo.is_empty() || repo.starts_with('.') || repo.contains('/') {
        fail!("{repo:?} is not a repo's name");
    }
    if places.app_checkouts_of(repo, lane)?.is_empty() {
        fail!(
            "{repo} has no {} app checkout recorded; builds app-checkout records one",
            lane.word()
        );
    }
    Ok(())
}

/// The lanes of <repo> that have an app checkout recorded.
fn lanes_of(places: &Places, repo: &str) -> Result<Vec<Lane>> {
    if repo.is_empty() || repo.starts_with('.') || repo.contains('/') {
        fail!("{repo:?} is not a repo's name");
    }
    let mut lanes = Vec::new();
    for lane in crate::repo_lanes::with_files(places, repo)? {
        if !places.app_checkouts_of(repo, lane)?.is_empty() {
            lanes.push(lane);
        }
    }
    if lanes.is_empty() {
        fail!("{repo} has no app checkout recorded; builds app-checkout records one");
    }
    Ok(lanes)
}

/// The lane whose line holds a ticket of <pid>.
fn lane_of_waiter(places: &Places, repo: &str, pid: i32) -> Result<Lane> {
    for lane in lanes_of(places, repo)? {
        if pids_in(&Queue::of(places, repo, lane).order()?).contains(&pid) {
            return Ok(lane);
        }
    }
    fail!("{pid} is not in {repo}'s queue")
}

/// Moves the waiter <pid> to right behind the holder, in the lane it waits
/// in, and tells every ticket's process to read the order again.
pub fn top(places: &Places, repo: &str, pid: i32) -> Result<()> {
    let lane = lane_of_waiter(places, repo, pid)?;
    let queue = Queue::of(places, repo, lane);
    queue.move_to_top(pid)?;
    signal_all(&pids_in(&queue.order()?), libc::SIGUSR1)
}

/// Puts the waiter <pid> (default the first of <lane>, or of the one lane
/// with waiters) ahead of the holder, stops the holder's build, and tells
/// every waiter to read the order again. The stopped build goes straight
/// behind the waiter and runs again by itself. With nothing holding the lock,
/// the same as `top`.
pub fn takeover(places: &Places, repo: &str, pid: Option<i32>, lane: Option<Lane>) -> Result<()> {
    let lane = match (pid, lane) {
        (Some(pid), None) => lane_of_waiter(places, repo, pid)?,
        (_, Some(lane)) => {
            check_repo(places, repo, lane)?;
            lane
        }
        (None, None) => {
            let mut waiting = Vec::new();
            for lane in lanes_of(places, repo)? {
                if Queue::of(places, repo, lane).order()?.len() > 1 {
                    waiting.push(lane);
                }
            }
            match waiting[..] {
                [lane] => lane,
                [] => fail!("nobody waits in {repo}'s queues"),
                _ => fail!("builds wait in both of {repo}'s lanes; name one with --lane or a pid"),
            }
        }
    };
    let queue = Queue::of(places, repo, lane);
    let holder = {
        let _guard = queue.guard()?;
        let locks = queue.locks()?;
        let holders = locks.holders();
        let mut order = queue.order()?;
        let holds = |name: &String| pid_of(name).is_some_and(|pid| holders.contains(&pid));
        let taker = match pid {
            Some(pid) => order.iter().position(|name| pid_of(name) == Some(pid)),
            None => order.iter().position(|name| !holds(name)),
        };
        let Some(taker) = taker else {
            match pid {
                Some(pid) => fail!("{pid} is not in the queue"),
                None => fail!("nobody waits in {repo}'s {} queue", lane.word()),
            }
        };
        if holds(&order[taker]) {
            fail!("{} holds a lock", pid.unwrap_or_default());
        }
        let name = order.remove(taker);
        if !locks.free.is_empty() {
            order.insert(Queue::first_waiter(&order, &holders), name);
            queue.write_order(&order)?;
            None
        } else {
            // Every lock is held: the build that joined last of the holders
            // is the one stopped.
            let Some(holder) = order.iter().rev().find(|name| holds(name)).cloned() else {
                fail!(
                    "every lock is held and no ticket in line is its holder's, so no build can be told to stop; kill its processes by pid"
                );
            };
            let processes = Processes::read()?;
            let Some(holder_pid) = pid_of(&holder).filter(|pid| processes.is_builds(*pid)) else {
                fail!(
                    "the holder's `builds` is gone, so its build can't be told to stop; kill its processes by pid"
                );
            };
            order.insert(0, name);
            queue.write_order(&order)?;
            Some(holder_pid)
        }
    };
    let order = queue.order()?;
    let waiters: Vec<i32> = pids_in(&order)
        .into_iter()
        .filter(|pid| Some(*pid) != holder)
        .collect();
    signal_all(&waiters, libc::SIGUSR1)?;
    if let Some(holder) = holder {
        stop_holder(holder)?;
    }
    Ok(())
}

/// Stops the build of <pid>, which holds a lock of a lane: SIGUSR2, which
/// lock.rs's handler answers by stopping the step that runs. A takeover
/// stops the holder that joined last; an install never stops a holder. A
/// process that ended before the signal reached it lets its lock go by itself, so the stop says so and
/// succeeds; any other failure fails it, since the build would run on.
pub fn stop_holder(pid: i32) -> Result<()> {
    match Processes::read()?.get(pid) {
        None => {
            crate::output::note(format!("process {pid} ended before builds could stop it"));
            return Ok(());
        }
        Some(process) if process.name != "builds" => fail!(
            "process {pid} ({}) holds a lane's lock but is not a builds process, so builds does not signal it",
            process.name
        ),
        Some(_) => {}
    }
    if unsafe { libc::kill(pid, libc::SIGUSR2) } == 0 {
        return Ok(());
    }
    let error = std::io::Error::last_os_error();
    if error.raw_os_error() == Some(libc::ESRCH) {
        crate::output::note(format!("process {pid} ended before builds could stop it"));
        return Ok(());
    }
    fail!("stopping the build of process {pid}: {error}")
}

/// Tells every ticket's process in <lane>'s line to read the order again: its
/// set of app checkouts changed.
pub fn repoint(places: &Places, repo: &str, lane: Lane) -> Result<()> {
    signal_all(
        &pids_in(&Queue::of(places, repo, lane).order()?),
        libc::SIGUSR1,
    )
}

/// The guard of the line in the folder <dir> (`Queue::guard`).
fn guard_in(dir: &Path) -> Result<Guard> {
    guard_at(&dir.join(".next"))
}

/// The tickets in the line in the folder <dir> (`Queue::order`).
fn order_in(dir: &Path) -> Result<Vec<String>> {
    Ok(Queue::line_file(&dir.join("order"))?.unwrap_or_default())
}

fn write_order_in(dir: &Path, order: &[String]) -> Result<()> {
    let text: String = order.iter().map(|name| format!("{name}\n")).collect();
    crate::whole_file::write(&dir.join("order"), text)
}

fn checkout_wait_file_in(dir: &Path, ticket: &str) -> PathBuf {
    dir.join(format!(".{ticket}.checkouts"))
}

/// Removes the file of the ticket <name> in the line in the folder <dir>,
/// and the record of the checkouts its build tried.
fn unlink_in(dir: &Path, name: &str) -> Result<()> {
    crate::whole_file::remove_if_present(&checkout_wait_file_in(dir, name))?;
    let path = dir.join(name);
    match std::fs::remove_file(&path) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            fail!("removing {}: {error}", path.display())
        }
        _ => Ok(()),
    }
}

/// Each record in the line's folder <dir> of a build that waits for the
/// checkout its agent owns (`Queue::record_owned_wait`): its path, and its
/// name between the dot and `.owned`, which starts with the build's process.
/// None when the folder is not there.
fn owned_wait_records_in(dir: &Path) -> Result<Vec<(PathBuf, String)>> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => fail!("reading {}: {error}", dir.display()),
    };
    let mut records = Vec::new();
    for entry in entries {
        let entry = entry.context(|| format!("reading {}", dir.display()))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if let Some(stem) = name
            .strip_prefix('.')
            .and_then(|rest| rest.strip_suffix(".owned"))
        {
            records.push((entry.path(), stem.to_string()));
        }
    }
    Ok(records)
}

/// Takes every build out of the line in the folder <dir>, with the records
/// of its wait, and returns their processes
/// (`drop_waiters_for_format_change`).
fn drop_waiters_in(dir: &Path) -> Result<Vec<i32>> {
    let _guard = guard_in(dir)?;
    let order = order_in(dir)?;
    let mut pids = pids_in(&order);
    for name in &order {
        unlink_in(dir, name)?;
    }
    write_order_in(dir, &[])?;
    for (path, stem) in owned_wait_records_in(dir)? {
        pids.extend(pid_of(&stem));
        crate::whole_file::remove_if_present(&path)?;
    }
    Ok(pids)
}

/// Takes every build out of every lane's line, with the records of its wait,
/// and tells each one's process to read the line again. Install runs this
/// when it changes the state's format, once every use of the state has ended
/// (install_gate.rs): each build still in a line then is a lane of the
/// earlier builds that waits for an app checkout, which holds no use and
/// wrote its records in the earlier format. The lane fails when it next reads
/// the line (install_gate.rs `LaneId::enter`), so it needs no place, and no
/// builds of the new format reads its records. It finds each line by its
/// folder in a repo's folder on the volume (lane.rs `app_of_queue_dir`), so it
/// reads no repo's `.app-build`; a volume that is not mounted holds no line.
pub fn drop_waiters_for_format_change(places: &Places) -> Result<()> {
    if !places.root.is_dir() {
        return Ok(());
    }
    for repo in places.repo_folder_names()? {
        for name in places.repo_entry_names(&repo)? {
            let dir = places.root.join(&repo).join(&name);
            if crate::lane::app_of_queue_dir(&name).is_some() && dir.is_dir() {
                let pids = drop_waiters_in(&dir)?;
                signal_all(&pids, libc::SIGUSR1)?;
            }
        }
    }
    Ok(())
}

/// `builds queue <repo> [--lane <lane>] [top <pid>]`.
pub fn cmd_queue(places: &Places, args: &crate::args::Args) -> Result<()> {
    let lane = args.value("lane")?;
    match args.positional() {
        [repo] => {
            let lanes = match lane {
                Some(word) => {
                    let lane = crate::repo_lanes::parse(places, repo, word)?;
                    check_repo(places, repo, lane)?;
                    vec![lane]
                }
                None => lanes_of(places, repo)?,
            };
            for lane in lanes {
                let queue = Queue::of(places, repo, lane);
                let order = queue.order()?;
                let first: Vec<i32> = order.iter().filter_map(|name| pid_of(name)).collect();
                let owners = crate::app_owner::read(places, repo, lane)?;
                for recorded in places.app_checkouts_recorded(repo, lane)? {
                    let checkout = recorded.entry();
                    let lock = places.app_lock_file(repo, lane, checkout);
                    if !crate::flock::is_held(&lock)? {
                        crate::output::answer_line(format!("{} {checkout}: free", lane.word()));
                    } else {
                        let real = std::fs::canonicalize(&lock).unwrap_or(lock.clone());
                        let holder = first.iter().find(|pid| {
                            procs::open_files(**pid)
                                .iter()
                                .any(|open| *open == real || *open == lock)
                        });
                        match holder {
                            Some(pid) => crate::output::answer_line(format!(
                                "{} {checkout}: holder {pid} {}",
                                lane.word(),
                                command_of(*pid)
                            )),
                            None => crate::output::answer_line(format!(
                                "{} {checkout}: held",
                                lane.word()
                            )),
                        }
                    }
                    if let Some(owner) = owners.owner_of(checkout) {
                        crate::output::answer_line(format!(
                            "{} {checkout}: owned by {}, whose builds alone run in it",
                            lane.word(),
                            owner.words()
                        ));
                        // The run record says which build holds the lock.
                        let record = places.app_lock_run_file(repo, lane, checkout);
                        let holds = crate::holder_run::HolderRun::read(&record)?.map(|run| run.pid);
                        if let Some(pid) = owners.lent_to(checkout)
                            && holds == Some(pid)
                        {
                            crate::output::answer_line(format!(
                                "{} {checkout}: lent to {pid}, a build of another agent that has no checkout it can use; its owner is not building, and keeps it",
                                lane.word()
                            ));
                        }
                    }
                    if let AddedBy::Builds { at, why, .. } = &recorded.added_by {
                        crate::output::answer_line(format!(
                            "{} {checkout}: builds added it at {}: {why}",
                            lane.word(),
                            local_minute(*at)
                        ));
                    }
                }
                for removed in places.app_checkouts_removed(repo, lane)? {
                    crate::output::answer_line(format!(
                        "{}: builds removed {} at {}: {}",
                        lane.word(),
                        removed.entry,
                        local_minute(removed.at),
                        removed.why
                    ));
                }
                for waiter in queue.owned_waits()? {
                    crate::output::answer_line(format!(
                        "{}: {} {} waits for {}, which its agent owns",
                        lane.word(),
                        waiter.pid,
                        command_of(waiter.pid),
                        waiter.checkout
                    ));
                }
                let waiting = queue.waiting()?;
                if waiting.is_empty() {
                    crate::output::answer_line(format!("{}: nobody waits", lane.word()));
                }
                for (at, (pid, _)) in waiting.iter().enumerate() {
                    crate::output::answer_line(format!(
                        "{}: {}. {pid} {}",
                        lane.word(),
                        at + 1,
                        command_of(*pid)
                    ));
                }
            }
            Ok(())
        }
        [repo, _top, pid] => match pid.parse() {
            Ok(pid) => top(places, repo, pid),
            Err(_) => fail!("{}", crate::command::Command::Queue.usage_text()),
        },
        _ => fail!("{}", crate::command::Command::Queue.usage_text()),
    }
}

/// `builds takeover <repo> [--lane <lane>] [<pid>]`.
pub fn cmd_takeover(places: &Places, args: &crate::args::Args) -> Result<()> {
    let lane = args.value("lane")?;
    let lane_of = |repo: &str| {
        lane.map(|word| crate::repo_lanes::parse(places, repo, word))
            .transpose()
    };
    match args.positional() {
        [repo] => takeover(places, repo, None, lane_of(repo)?),
        [repo, pid] => match pid.parse() {
            Ok(pid) => takeover(places, repo, Some(pid), lane_of(repo)?),
            Err(_) => fail!("{}", crate::command::Command::Takeover.usage_text()),
        },
        _ => fail!("{}", crate::command::Command::Takeover.usage_text()),
    }
}

fn command_of(pid: i32) -> String {
    procs::args(pid)
        .map(|args| args.join(" "))
        .unwrap_or_else(|| "(gone)".to_string())
}

#[cfg(test)]
#[path = "queue_tests.rs"]
mod tests;
