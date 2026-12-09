//! Which Mac an app's build runs on. Each app of an app build goes to one
//! Mac: among the Macs where its first step starts now, when any is, it
//! waits for a core in the token pool of each at once and goes to the one
//! where its first step would finish first (token_place.rs), oldest job
//! first across the Macs. A step the repo keeps on this Mac (a `here` line)
//! keeps the app's build here (app_build.rs `place_of`); a step in the iOS
//! simulator of a build on a Mac that keeps no simulator devices runs on
//! this Mac on its own (app_build.rs `DeviceCopy`).
//!
//! A Mac that runs no macOS (a Linux host), does not answer, has less free
//! disk than the floor's target, or is recorded as refusing the app's builds
//! (host.rs `refusing_builds_of`) takes none. A build whose steps open
//! windows goes to a Mac that can show them when one can (host_display.rs
//! `WaitReason`), and a build held for a Mac's display leaves it for another
//! that can show them and where its step starts now (`host_to_leave_for`).

use std::collections::HashMap;
use std::time::{Duration, Instant};

use crate::fail;
use crate::fail::Result;
use crate::host::{self, Ssh};
use crate::lane::Lane;
use crate::places::Places;

/// Which Macs one app of an app build may run on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Where {
    /// Only this Mac: for a step the repo keeps here (`here` lines) and the
    /// android `build-app`.
    Here,
    /// Any Mac that takes app builds.
    Anywhere,
    /// Only the host named, which an agent chooses with `builds app-build
    /// --host` (never this Mac: that is `Here`).
    On(String),
}

impl Where {
    /// This Mac for the name of this Mac (`host::LOCAL`), else the host.
    pub fn on_host(name: &str) -> Where {
        if name == host::LOCAL {
            Where::Here
        } else {
            Where::On(name.to_string())
        }
    }

    /// Whether the build may run on the host <name>.
    pub fn allows(&self, name: &str) -> bool {
        match self {
            Where::Here => name == host::LOCAL,
            Where::Anywhere => true,
            Where::On(host) => host == name,
        }
    }
}

/// A step of a build, as it asks its host's record (app_job.rs
/// `AppJob::take`): the step's name, its job and the things it uses.
#[derive(Clone, Copy)]
pub struct StepAsk<'a> {
    pub step: &'a str,
    pub job: crate::reservations::Job,
    pub things: crate::reservations::Things,
}

/// The start of the name of a job of the build in the tree <tree> of
/// <repo>, for each step of its build.
pub fn job_prefix(repo: &str, tree: &str) -> String {
    format!("{repo}'s {tree}, step ")
}

/// The name of the job that runs <step> of the build in the tree <tree> of
/// <repo>, as the core ledger and the jobs table name it.
pub fn job_what(repo: &str, tree: &str, step: &str) -> String {
    job_prefix(repo, tree) + step
}

/// What an app's build asks of the Mac it runs on: where it may run, what
/// its steps do with windows, so that it goes to a Mac that can run them when
/// one can, and what its first step uses, so that it goes where that step
/// starts.
#[derive(Clone)]
pub struct Takes {
    pub allowed: Where,
    /// The live rule the build reads once at its start.
    pub rule: crate::reservations::Rule,
    pub windows: crate::host_display::Windows,
    pub need: crate::reservations::Things,
    /// The free disk under which a host takes no app build
    /// (`Rules::floor_target_kib`).
    pub floor_kib: u64,
}

/// What each host answered to one question, asked once for each when a build
/// first needs it: its room for a step (`Rooms`), or why it cannot draw a
/// window scene (`Screens`). An answer that a screen's state gives goes stale,
/// since a person unlocks a screen or closes a dialog while a build waits, so
/// `Screens` asks again once an answer is `SCREEN_FRESH` old.
struct Asked<'a, T> {
    places: &'a Places,
    ssh: &'a Ssh,
    takes: &'a Takes,
    asked: HashMap<String, (Instant, std::result::Result<T, String>)>,
    /// How long an answer stands; None for as long as the build asks.
    fresh_for: Option<Duration>,
}

/// How long a host's answer about its screen stands.
const SCREEN_FRESH: Duration = Duration::from_secs(15);

type Rooms<'a> = Asked<'a, Room>;
type Screens<'a> = Asked<'a, Option<crate::host_display::WaitReason>>;

impl<T: Clone> Asked<'_, T> {
    /// <host>'s answer to <ask>, or what went wrong asking it.
    fn ask(
        &mut self,
        host: &str,
        ask: impl Fn(&Ssh, &host::Host) -> std::result::Result<T, String>,
    ) -> std::result::Result<T, String> {
        if let Some((at, known)) = self.asked.get(host)
            && self.fresh_for.is_none_or(|fresh| at.elapsed() < fresh)
        {
            return known.clone();
        }
        let answer = match host::all(self.places) {
            Err(error) => Err(error.text()),
            Ok(hosts) => match hosts.iter().find(|known| known.name == host) {
                None => Err(format!("`builds host list` does not have host {host}")),
                Some(known) => ask(self.ssh, known),
            },
        };
        self.asked
            .insert(host.to_string(), (Instant::now(), answer.clone()));
        answer
    }
}

/// Whether a build's first step starts on a host now, in the host's record
/// (reservations.rs `starts_on`), by the rule the record admits a step on. A
/// build goes where its steps start, not where they wait.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Room {
    starts: bool,
    /// How this host ranks for a new job by what its token pool has to give
    /// (host_spare.rs).
    rank: crate::host_spare::Rank,
}

impl Rooms<'_> {
    /// <host>'s room for the build's first step (`Room`), or why it takes no
    /// app build: it does not answer, runs no macOS, or has less free disk
    /// than the floor's target. This Mac always takes them.
    fn of(&mut self, host: &str) -> std::result::Result<Room, String> {
        let (places, takes) = (self.places, self.takes);
        self.ask(host, |ssh, known| {
            let probe = host::probe(places, ssh, known);
            let floor_kib = if known.target.is_none() {
                0
            } else {
                takes.floor_kib
            };
            if let Some(why) = host::passed_over(known, &probe, floor_kib) {
                return Err(why.to_string());
            }
            let probe = probe.expect("passed_over passes over a host that does not answer");
            if probe.platform.os != crate::host_platform::Os::Mac {
                return Err(format!(
                    "it runs {}, and app builds run only on a Mac",
                    probe.platform.os.word()
                ));
            }
            let capacity = crate::reservations::Capacity {
                host: known.name.clone(),
                cores: probe.cores,
            };
            // A pool that does not answer ranks after those that do.
            let spare = crate::host_spare::on(places, ssh, known).ok();
            let pressed = probe.memory.pressure != crate::host_memory::Pressure::Normal;
            crate::reservations::starts_on(places, &capacity, takes.need, takes.rule)
                .map(|starts| Room {
                    starts,
                    rank: crate::host_spare::Rank::of(pressed, spare),
                })
                .map_err(|error| error.text())
        })
    }
}

/// <hosts> sorted by whether they can run a build's window steps
/// (`Screens::sort`).
struct Sorted {
    /// The hosts that can.
    drawing: Vec<String>,
    /// The hosts that cannot.
    blocked: Vec<String>,
    /// Why each of `blocked` cannot, as a line for the build's note.
    closed: Vec<String>,
    /// The hosts that did not answer, each with what went wrong.
    unanswered: Vec<String>,
}

impl Screens<'_> {
    /// <hosts> sorted by whether they can run the window steps of a build
    /// with <windows>: a host with a locked screen, a system alert or a
    /// loginwindow dialog over the apps, a closed lid with no display, for a
    /// step that draws, or an Automation Mode that asks for a password, for a
    /// step that drives the UI, cannot (host_display.rs `WaitReason`). This
    /// Mac has a display, and when the build drives no UI no question is
    /// asked of it.
    fn sort(&mut self, hosts: Vec<String>, windows: crate::host_display::Windows) -> Sorted {
        let mut sorted = Sorted {
            drawing: Vec::new(),
            blocked: Vec::new(),
            closed: Vec::new(),
            unanswered: Vec::new(),
        };
        for name in hosts {
            let host_windows = windows.on(name != host::LOCAL);
            if host_windows == crate::host_display::Windows::default() {
                sorted.drawing.push(name);
                continue;
            }
            let cannot = self.ask(&name, |ssh, known| {
                crate::host_display::read(ssh, known)
                    .map(|reading| reading.display.reasons(host_windows).into_iter().next())
            });
            match cannot {
                Ok(None) => sorted.drawing.push(name),
                Ok(Some(reason)) => {
                    let (fix, run) = crate::host_display::fix(&name, &reason);
                    let fix = match run {
                        Some(command) => format!("{fix} `{command}`"),
                        None => fix,
                    };
                    sorted.closed.push(format!(
                        "{} ({}, so it cannot run this build's window steps. {fix})",
                        host::place(&name),
                        reason.words()
                    ));
                    sorted.blocked.push(name);
                }
                Err(said) => sorted
                    .unanswered
                    .push(format!("{} ({said})", host::place(&name))),
            }
        }
        sorted
    }

    /// <hosts> that can run the window steps of a build with <windows>, and
    /// the others, each with why not. When none can, the hosts that cannot
    /// come back in the first list: the build goes to one and holds its
    /// window steps until the host can, or leaves it for a host that can
    /// (`host_to_leave_for`).
    fn split(
        &mut self,
        hosts: Vec<String>,
        windows: crate::host_display::Windows,
    ) -> (Vec<String>, Vec<String>) {
        let Sorted {
            drawing,
            blocked,
            closed,
            mut unanswered,
        } = self.sort(hosts, windows);
        if drawing.is_empty() {
            return (blocked, unanswered);
        }
        unanswered.extend(closed);
        (drawing, unanswered)
    }
}

/// <hosts> in the order a build tries them: a host where the build's first
/// step starts now (`Room::starts`) first, then the one whose token pool has
/// the most free tokens less those that hungry jobs wait for, a host whose
/// memory pressure is not normal last, and this Mac on a tie (host_spare.rs),
/// with no asking when the only host is this Mac. A host that takes no app
/// build (`Rooms::of`) is left out, and named in the second list. The third
/// list has the room of each host asked.
fn by_room(
    rooms: &mut Rooms,
    hosts: Vec<String>,
) -> (Vec<String>, Vec<String>, HashMap<String, Room>) {
    if hosts.iter().all(|name| name == host::LOCAL) {
        return (hosts, Vec::new(), HashMap::new());
    }
    let mut ranked = Vec::new();
    let mut skipped = Vec::new();
    let mut asked = HashMap::new();
    for name in hosts {
        match rooms.of(&name) {
            Ok(room) => {
                ranked.push((room, name.clone()));
                asked.insert(name, room);
            }
            Err(error) => skipped.push(format!("{} ({error})", host::place(&name))),
        }
    }
    ranked.sort_by_key(|(room, name)| (!room.starts, room.rank, name != host::LOCAL));
    (
        ranked.into_iter().map(|(_, name)| name).collect(),
        skipped,
        asked,
    )
}

/// What a build asks hosts, each question once for each host: their room
/// (`Rooms`) and whether they can run window steps (`Screens`).
pub struct Hosts<'a> {
    rooms: Rooms<'a>,
    screens: Screens<'a>,
    places: &'a Places,
    lane: Lane,
}

impl<'a> Hosts<'a> {
    pub fn new(places: &'a Places, ssh: &'a Ssh, lane: Lane, takes: &'a Takes) -> Hosts<'a> {
        Hosts {
            rooms: Rooms {
                places,
                ssh,
                takes,
                asked: HashMap::new(),
                fresh_for: None,
            },
            screens: Screens {
                places,
                ssh,
                takes,
                asked: HashMap::new(),
                fresh_for: Some(SCREEN_FRESH),
            },
            places,
            lane,
        }
    }

    /// The hosts the build may run on, but for those in <left>, each line of
    /// the second list naming a host that refuses the lane's builds.
    fn allowed(&self, left: &[String]) -> Result<(Vec<String>, Vec<String>)> {
        let takes = self.rooms.takes;
        let refusing = host::refusing_builds_of(self.places, self.lane)?;
        let mut hosts = Vec::new();
        let mut refused = Vec::new();
        for known in host::all(self.places)? {
            let name = known.name;
            if !takes.allowed.allows(&name) || left.contains(&name) {
                continue;
            }
            match refusing.iter().find(|refusal| refusal.host == name) {
                Some(refusal) => {
                    refused.push(format!("{} ({})", host::place(&name), refusal.words()))
                }
                None => hosts.push(name),
            }
        }
        Ok((hosts, refused))
    }

    /// The host that the lane's build runs on, among the hosts it may run on
    /// but for those in <left>, after those that cannot show its windows when
    /// another can, and those where its first step starts now when any is
    /// (`by_room`): with one such host, that one; with several, the one
    /// where its first step would finish first (token_place.rs
    /// `place_among`), counting what starting on each adds there
    /// (<extra>, by the host's name), where the build waits for a core on
    /// each at once as <job> (the placement's name, when the build started
    /// in milliseconds since 1970, and its words). Its placements end once it has its host,
    /// which frees the token it was granted: the build then sets up its tree
    /// there, which may wait for another build's turn and for the tree's
    /// locks, and its steps join the pool at the build's start, so that each
    /// gets the next free token before every job that started after it.
    /// While builds is paused, a build that is not the
    /// <person>'s places nothing, and takes the first host in the order of
    /// `by_room`, as it does when no pool takes the placement. Comes with a
    /// line for each host passed over. Fails, naming why each host was passed
    /// over, when none can take the build.
    pub fn pick(
        &mut self,
        left: &[String],
        (job, person): ((&str, i64, &str), bool),
        extra: &dyn Fn(&str) -> Result<crate::token_place::Extra>,
        say: &dyn Fn(String),
    ) -> Result<(String, Vec<String>)> {
        let takes = self.rooms.takes;
        let (hosts, mut skipped) = self.allowed(left)?;
        let (hosts, undrawn) = if takes.windows != crate::host_display::Windows::default() {
            self.screens.split(hosts, takes.windows)
        } else {
            (hosts, Vec::new())
        };
        let (ordered, unanswered, rooms) = by_room(&mut self.rooms, hosts);
        skipped.extend(unanswered);
        skipped.extend(undrawn);
        // The hosts where the first step starts now, when any does: on the
        // others it would wait in the record for what it uses, whatever its
        // pool frees.
        let starting: Vec<String> = ordered
            .iter()
            .filter(|name| rooms.get(*name).is_some_and(|room| room.starts))
            .cloned()
            .collect();
        let candidates = if starting.is_empty() {
            ordered
        } else {
            starting
        };
        let paused = !person && crate::pause::read(self.places)?.is_some();
        if candidates.len() > 1 && !paused {
            let mut ways = Vec::new();
            for name in &candidates {
                let known = host::named(self.places, name)?;
                ways.push((
                    crate::token_place::way_on(self.places, self.rooms.ssh, &known, job)?,
                    extra(name)?,
                ));
            }
            match crate::token_place::place_among(ways, job, say)? {
                // The placement ends as it drops here.
                Ok(won) => return Ok((candidates[won.at].clone(), skipped)),
                Err(gone) => skipped.push(format!(
                    "every token pool ({}), which took no placement: {}",
                    candidates
                        .iter()
                        .map(|name| host::place(name))
                        .collect::<Vec<_>>()
                        .join(" and "),
                    gone.join("; ")
                )),
            }
        }
        match candidates.into_iter().next() {
            Some(first) => Ok((first, skipped)),
            None if skipped.is_empty() && !left.is_empty() => fail!(
                "the {} build left {}, and no other Mac may take it",
                self.lane.word(),
                left.iter()
                    .map(|name| host::place(name))
                    .collect::<Vec<_>>()
                    .join(" and ")
            ),
            None => fail!(
                "no Mac can take the {} build: {}",
                self.lane.word(),
                skipped.join("; ")
            ),
        }
    }

    /// The host, other than <from>, that can run the build's window steps
    /// now and where its first step starts now, in the order of `by_room`,
    /// with a line for each host that gave no answer; None when none can, or
    /// when the build may run only on <from>. The build leaves <from> for it
    /// while a dialog covers <from>'s apps, which no agent can close.
    pub fn host_to_leave_for(
        &mut self,
        from: &str,
    ) -> std::result::Result<(Option<String>, Vec<String>), String> {
        let takes = self.rooms.takes;
        let (hosts, _) = self
            .allowed(&[from.to_string()])
            .map_err(|error| error.text())?;
        let Sorted {
            drawing,
            mut unanswered,
            ..
        } = self.screens.sort(hosts, takes.windows);
        let (ordered, skipped, rooms) = by_room(&mut self.rooms, drawing);
        unanswered.extend(skipped);
        let to = ordered
            .into_iter()
            .find(|name| rooms.get(name).is_some_and(|room| room.starts));
        Ok((to, unanswered))
    }
}

#[cfg(test)]
#[path = "app_place_tests.rs"]
mod tests;
