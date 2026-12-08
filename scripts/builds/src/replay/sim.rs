//! The simulated clock and hosts of a replay (replay/mod.rs): jobs ask for
//! their cores when the record says, or a recorded gap after the job before
//! them ended, and builds' own admission (reservations.rs `decide`) places
//! them on simulated hosts, under the rule the replay tries.
//!
//! The clock moves one `TICK_MS` at a time. After any job asks or ends, the
//! line looks again: each waiting job, in line order, asks `decide`, and a job
//! that starts or that has an idle device shut down for its memory changes
//! the hosts, so the line looks again from its head, as each waiting job
//! does when the live ledger changes. A host's simulated record is the
//! running jobs' reservations (`Held`) and the waiting jobs (`Waiter`), its
//! cores and its memory, and the simulator devices that jobs leased there,
//! which stay booted when their job ends, as on this Mac.
//!
//! A job's CPU time is fixed: it uses each stretch of its work (`Stretch`) at
//! the cores the record shows it kept busy then, but at most at the cores its
//! tools run with when its tools take a core count
//! (`Job::takes_core_count`) and run with fewer cores than they had in the
//! record. Before its CPU work it holds its
//! cores for the time the record shows it held them beyond its run
//! (`Job::before_ms`). The jobs of a host share its cores with the work
//! outside builds that the host's CPU samples show (`Host::background`):
//! when they would keep more cores busy than that work leaves, each runs
//! slower by the same share.
//!
//! Under a rule that tracks CPU (`Rule::tracks_cpu`), each running job's
//! reservation follows the cores it keeps busy from tick to tick, and the
//! line looks again whenever one shrinks.
//!
//! The time a job waits counts, for each of its hosts, for the reason the
//! line's last look gave (reservations.rs `WaitReason`), with the clock a
//! live wait counts with (reservations.rs `WaitClock`).

use std::collections::{BTreeMap, HashMap, HashSet};

use crate::fail::Result;
use crate::reservations::{
    self, Around, Booking, Capacity, Decision, DeviceNow, Held, HostMemory, HostNow, Ledger, Look,
    Named, Priority, Request, Rule, Standing, Taken, Taker, Things, Use, WaitClock, Waited, Waiter,
};

/// How far the simulated clock moves at a time.
pub const TICK_MS: i64 = 1000;

/// The fewest cores a host's jobs share however busy its other work keeps
/// it: they run 5 nice values below that work, which still leaves them some.
const FLOOR_CORES: f64 = 1.0;

/// A stretch of a job's run: <cpu_ms> of CPU time, which its processes used
/// over <wall_ms> in the record, with the cores its tools had then. A
/// stretch of no CPU time, such as a wait for a device or a network, takes
/// its wall time however busy its host is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Stretch {
    pub cpu_ms: f64,
    pub wall_ms: f64,
}

impl Stretch {
    /// The cores its processes kept busy in the record.
    fn rate(self) -> f64 {
        self.cpu_ms / self.wall_ms
    }
}

/// When a job asks for its cores.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Arrival {
    /// At a time of the record, in milliseconds since 1970.
    At(i64),
    /// <gap_ms> after the job of index <job> ended: a build's next step, or
    /// an agent's next run.
    After { job: usize, gap_ms: i64 },
}

/// A job that the replay runs.
#[derive(Clone, Debug)]
pub struct Job {
    /// What the job is: "bae's builds-mac-1, step macos-tests".
    pub what: String,
    pub kind: reservations::Job,
    pub priority: Priority,
    /// The cores it books under the replay's rule.
    pub booking: Booking,
    /// The most cores its kind kept busy in its measured runs
    /// (`Request::busy_at_most`).
    pub busy_at_most: Option<u32>,
    pub memory: u64,
    pub things: Things,
    /// The hosts that can take it, in the order that breaks a tie.
    pub hosts: Vec<String>,
    /// What names the runs whose host is warm for it (a cargo run's
    /// worktree and subcommand): the host of the last of them it prefers
    /// (`Request::preferred`). None for a job that prefers no host.
    pub warm: Option<String>,
    pub arrival: Arrival,
    /// How long it holds its cores before its CPU work: what the record
    /// shows it held them for beyond its run, such as the copy of a checkout
    /// to a host or the boot of a device.
    pub before_ms: i64,
    pub work: Vec<Stretch>,
    /// The cores its tools ran with in the record, at which its stretches'
    /// rates were measured.
    pub tools_then: u32,
    /// Whether it leaves to window steps a host that alone can show their
    /// windows while one waits for it (reservations.rs `host_left_free`).
    pub leaves_window_host: bool,
    /// Its part in an app build whose host the rule places.
    pub build: BuildPart,
}

/// A job's part in an app build whose host the rule places
/// (`Placement::MostMemoryLeft`).
#[derive(Clone, Debug)]
pub enum BuildPart {
    /// Not a step of such a build.
    Alone,
    /// The first step, which picks the host of all the build's steps, with
    /// what each of the build's steps asks for.
    First(Vec<reservations::Need>),
    /// A later step, which runs where the first step <first> ran, in the
    /// checkout that step took, but on this Mac when it runs in a simulator
    /// device and that host keeps none.
    Follows(usize),
}

/// A simulated host.
#[derive(Clone, Debug)]
pub struct Host {
    pub capacity: Capacity,
    /// Its memory as builds books it: its memory, what macOS and the person's
    /// apps use, and what each warm thing books. Whether Gradle daemons run
    /// there is the replay's own: they run from the first job that uses
    /// them on.
    pub memory: HostMemory,
    /// What a booted device of builds that no job runs in books there.
    pub idle_device: u64,
    /// The cores that work outside builds' jobs kept busy there, from each
    /// time on (milliseconds since 1970), in time order; `run` fails on a
    /// host with none.
    pub background: Vec<(i64, f64)>,
    /// The window jobs it can show, by whether they draw window scenes
    /// (cargo_place.rs `shows_windows`).
    pub shows_windows: Vec<bool>,
}

impl Host {
    /// The cores its work outside builds' jobs keeps busy at <at>: the last
    /// figure at or before it, or the first one before any.
    fn background_at(&self, at: i64) -> f64 {
        let after = self.background.partition_point(|(from, _)| *from <= at);
        self.background[after.saturating_sub(1)].1
    }
}

/// What happened to one job in the replay.
#[derive(Clone, Debug, PartialEq)]
pub struct Ran {
    pub asked_ms: i64,
    pub started_ms: i64,
    pub ended_ms: i64,
    pub host: String,
    /// How long its CPU work took, and how long it would have taken with
    /// its host's cores to itself.
    pub busy_ms: f64,
    pub alone_ms: f64,
    /// What it waited for, by host and then reason.
    pub waits: Vec<Waited>,
}

impl Ran {
    pub fn waited_ms(&self) -> i64 {
        self.started_ms - self.asked_ms
    }
}

/// What a host did in the replay.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HostRun {
    /// The cores in use, its other work's and the jobs', summed over each
    /// tick of each quarter hour, by the quarter's start (milliseconds since
    /// 1970), with the ticks counted.
    pub quarters: BTreeMap<i64, (f64, u32)>,
    /// The cores in use summed over the ticks while a job waited for the
    /// host, and how many ticks that was.
    pub while_waited: (f64, u32),
    /// How many times the line shut down an idle simulator device there for
    /// a waiting job's memory.
    pub shutdowns: u32,
}

/// What a replay gives: each job's run, in the order of the jobs, and each
/// host's.
#[derive(Clone, Debug, PartialEq)]
pub struct Replay {
    pub jobs: Vec<Ran>,
    pub hosts: BTreeMap<String, HostRun>,
}

/// A booted or shut-down simulator device of builds on a host.
#[derive(Clone, Debug)]
struct Device {
    name: String,
    booted: bool,
    /// When a job last let it go, in milliseconds since 1970.
    idle_since: Option<i64>,
}

/// A job in line.
#[derive(Clone, Debug)]
struct InLine {
    job: usize,
    asked_ms: i64,
    number: u64,
    /// The time it has waited for each of its hosts, by reason, as the
    /// line's looks find it.
    clock: WaitClock,
    /// What the line's latest look found on each of its hosts; empty before
    /// its first look.
    looks: Vec<Look>,
}

/// A job that holds its cores.
#[derive(Clone, Debug)]
struct Holding {
    job: usize,
    asked_ms: i64,
    /// What it waited for (`Ran::waits`).
    waits: Vec<Waited>,
    started_ms: i64,
    host: String,
    /// The cores it got, which its tools run with.
    cores: u32,
    device: Option<String>,
    /// The time left before its CPU work.
    before_ms: f64,
    /// The stretch it is in, and the share of the stretch left.
    stretch: usize,
    left: f64,
    busy_ms: f64,
    alone_ms: f64,
}

impl Holding {
    /// The cores it keeps busy in <stretch> with its host to itself: the
    /// stretch's rate, but at most its cores when its tools take a core
    /// count and run with fewer cores than they had in the record.
    fn rate(&self, job: &Job, stretch: Stretch) -> f64 {
        let rate = stretch.rate();
        if job.kind.takes_core_count() && self.cores < job.tools_then {
            rate.min(f64::from(self.cores))
        } else {
            rate
        }
    }

    /// The cores it keeps busy now with its host to itself. None while it
    /// holds its cores before its run.
    fn width(&self, job: &Job) -> Option<f64> {
        if self.before_ms > 0.0 {
            return None;
        }
        Some(
            job.work
                .get(self.stretch)
                .map_or(0.0, |stretch| self.rate(job, *stretch)),
        )
    }

    fn done(&self, job: &Job) -> bool {
        self.before_ms <= 0.0 && self.stretch >= job.work.len()
    }
}

/// Takes the things of a simulated host: the windows, which a job holds
/// alone or shares as the live window lock does (`HostNow::waits_for`), and
/// the first device `HostNow::devices_to_try` names, which no process outside
/// the record ever holds here.
struct SimThings;

impl Taker for SimThings {
    /// The device the job leases.
    type Holds = Option<String>;

    fn take(
        &mut self,
        request: &Request,
        now: &HostNow,
        memory: bool,
    ) -> Result<Taken<Self::Holds>> {
        let held = now.waits_for(Things {
            simulator: false,
            ..request.things
        });
        if held.window.is_some() || held.gradle {
            return Ok(Taken::Waits(Vec::new()));
        }
        let device = request
            .things
            .simulator
            .then(|| now.devices_to_try().next())
            .flatten();
        if memory && !now.memory_fits_with(request, device.as_slice()) {
            return Ok(Taken::Waits(Vec::new()));
        }
        Ok(Taken::All(device))
    }
}

/// The state of a replay as its clock moves.
struct Sim<'a> {
    hosts: &'a [Host],
    jobs: &'a [Job],
    rule: Rule,
    now: i64,
    /// The jobs that ask at a time, by the time.
    arrivals: BTreeMap<i64, Vec<usize>>,
    /// The jobs that ask once the job of each index ends, with the gap.
    followers: HashMap<usize, Vec<(usize, i64)>>,
    line: Vec<InLine>,
    holding: Vec<Holding>,
    devices: HashMap<String, Vec<Device>>,
    /// The host of the last run of each warm name (`Job::warm`).
    warm: HashMap<String, String>,
    /// The hosts where a job has started the Gradle daemons.
    gradle: HashSet<String>,
    joined: u64,
    ran: Vec<Option<Ran>>,
    host_runs: BTreeMap<String, HostRun>,
}

/// Runs <jobs> on <hosts> under <rule> until every job has ended. Fails when
/// a host has no figures of its work outside builds' jobs, when a job names a
/// host that <hosts> lacks, or when jobs wait while no job runs or will ask,
/// which no rule allows.
pub fn run(hosts: &[Host], jobs: &[Job], rule: Rule) -> Result<Replay> {
    let mut sim = Sim {
        hosts,
        jobs,
        rule,
        now: 0,
        arrivals: BTreeMap::new(),
        followers: HashMap::new(),
        line: Vec::new(),
        holding: Vec::new(),
        devices: hosts
            .iter()
            .filter(|host| host.memory.keeps_simulators && host.capacity.host == crate::host::LOCAL)
            .map(|host| {
                let devices = (1..=rule.devices_booted)
                    .map(|number| Device {
                        name: crate::simulator::device_name(number),
                        booted: true,
                        idle_since: None,
                    })
                    .collect();
                (host.capacity.host.clone(), devices)
            })
            .collect(),
        warm: HashMap::new(),
        gradle: HashSet::new(),
        joined: 0,
        ran: vec![None; jobs.len()],
        host_runs: hosts
            .iter()
            .map(|host| (host.capacity.host.clone(), HostRun::default()))
            .collect(),
    };
    if let Some(host) = hosts.iter().find(|host| host.background.is_empty()) {
        crate::fail!(
            "host {} has no CPU samples in the span, so the replay cannot tell what its work outside builds used",
            host.capacity.host
        );
    }
    for (index, job) in jobs.iter().enumerate() {
        if let Some(name) = job
            .hosts
            .iter()
            .find(|name| !hosts.iter().any(|host| host.capacity.host == **name))
        {
            crate::fail!("{} runs on host {name}, which the replay lacks", job.what);
        }
        match job.arrival {
            Arrival::At(at) => sim.arrivals.entry(at).or_default().push(index),
            Arrival::After {
                job: before,
                gap_ms,
            } => sim
                .followers
                .entry(before)
                .or_default()
                .push((index, gap_ms)),
        }
    }
    sim.now = match sim.arrivals.keys().next() {
        Some(first) => *first,
        None => {
            return Ok(Replay {
                jobs: Vec::new(),
                hosts: sim.host_runs,
            });
        }
    };
    loop {
        let mut changed = sim.ask_due();
        if changed {
            changed = sim.admit()?;
        }
        if sim.holding.is_empty() && sim.line.is_empty() {
            match sim.arrivals.keys().next() {
                Some(next) => {
                    sim.now = *next;
                    continue;
                }
                None => break,
            }
        }
        if sim.holding.is_empty() && !changed && !sim.line.is_empty() && sim.arrivals.is_empty() {
            let waiting: Vec<&str> = sim
                .line
                .iter()
                .map(|in_line| jobs[in_line.job].what.as_str())
                .collect();
            crate::fail!(
                "the replay stalls: {} wait while no job runs or will ask",
                waiting.join(", ")
            );
        }
        sim.tick()?;
    }
    let ran: Option<Vec<Ran>> = sim.ran.into_iter().collect();
    match ran {
        Some(jobs) => Ok(Replay {
            jobs,
            hosts: sim.host_runs,
        }),
        None => crate::fail!("the replay ended with a job that never ran"),
    }
}

impl Sim<'_> {
    /// Puts in line each job whose time to ask has come; whether any did.
    fn ask_due(&mut self) -> bool {
        let due: Vec<i64> = self
            .arrivals
            .range(..=self.now)
            .map(|(at, _)| *at)
            .collect();
        for at in &due {
            for job in self.arrivals.remove(at).expect("listed above") {
                self.joined += 1;
                self.line.push(InLine {
                    job,
                    asked_ms: *at,
                    number: self.joined,
                    clock: WaitClock::default(),
                    looks: Vec::new(),
                });
            }
        }
        !due.is_empty()
    }

    /// The records of the hosts now: each running job's reservation and each
    /// waiting job.
    fn ledger(&self) -> Ledger {
        Ledger {
            reserved: self
                .holding
                .iter()
                .map(|holding| {
                    let job = &self.jobs[holding.job];
                    Held {
                        pid: holding.job as i32,
                        id: holding.job.to_string(),
                        host: holding.host.clone(),
                        cores: holding.cores,
                        uses: Use::Run { memory: job.memory },
                        named: Named {
                            devices: holding.device.iter().cloned().collect(),
                            gradle: job.things.gradle,
                            window: job.things.window.map(|window| window.access),
                        },
                        what: job.what.clone(),
                        worktree: None,
                        from: job.booking.from.clone(),
                        // A replayed job waits its turn.
                        standing: Standing::waits(job.priority),
                        started: nanos(holding.started_ms),
                        lent: Vec::new(),
                        back: Vec::new(),
                        suspension: None,
                    }
                })
                .collect(),
            waiting: self.waiters(),
        }
    }

    /// The waiting jobs as the ledger lists them, in line order.
    fn waiters(&self) -> Vec<Waiter> {
        let mut waiting: Vec<Waiter> = self
            .line
            .iter()
            .map(|in_line| {
                let job = &self.jobs[in_line.job];
                Waiter {
                    pid: in_line.job as i32,
                    joined: nanos(in_line.asked_ms),
                    number: in_line.number,
                    priority: job.priority,
                    job: job.kind,
                    what: job.what.clone(),
                    worktree: None,
                    cores: job.kind.asked_cores(false, job.booking.cores),
                    memory: job.memory,
                    things: job.things,
                    hosts: self.hosts_of(in_line.job),
                    looks: in_line.looks.clone(),
                }
            })
            .collect();
        waiting.sort_by_key(|waiter| (waiter.priority, waiter.joined, waiter.pid, waiter.number));
        waiting
    }

    /// The devices of <host> as a job reads them when it looks for room.
    fn devices_now(&self, host: &Host) -> Vec<DeviceNow> {
        let mut devices: Vec<DeviceNow> = self
            .devices
            .get(&host.capacity.host)
            .into_iter()
            .flatten()
            .map(|device| DeviceNow {
                name: device.name.clone(),
                booted: device.booted,
                memory: device.booted.then_some(host.idle_device),
                idle_since: device
                    .idle_since
                    .map(|at| std::time::UNIX_EPOCH + std::time::Duration::from_millis(at as u64)),
            })
            .collect();
        devices.sort_by_key(|device| crate::simulator::device_number(&device.name));
        devices
    }

    /// Whether <name> alone of the hosts shows the windows of a job that
    /// <draws> window scenes or not (cargo_place.rs `alone_shows`).
    fn shows_windows_alone(&self, name: &str, draws: bool) -> Result<bool> {
        let names: Vec<&str> = self
            .hosts
            .iter()
            .map(|host| host.capacity.host.as_str())
            .collect();
        crate::cargo_place::alone_shows(name, &names, |named| {
            Ok(self.host(named).shows_windows.contains(&draws))
        })
    }

    /// The hosts the job of <index> may run on now: those it names, or for a
    /// later step of a build, the host where the build's first step ran, which
    /// is this Mac for a step in a simulator device when that host keeps none;
    /// none until the first step has run, since the step has no checkout and
    /// waits for no host.
    fn hosts_of(&self, index: usize) -> Vec<String> {
        let job = &self.jobs[index];
        match &job.build {
            BuildPart::Follows(first) => match &self.ran[*first] {
                Some(first)
                    if job.things.simulator && !self.host(&first.host).memory.keeps_simulators =>
                {
                    vec![crate::host::LOCAL.to_string()]
                }
                Some(first) => vec![first.host.clone()],
                None => Vec::new(),
            },
            // The first step of a build in a simulator device takes a
            // checkout on a host that keeps simulator devices.
            BuildPart::First(_) if job.things.simulator => job
                .hosts
                .iter()
                .filter(|name| self.host(name).memory.keeps_simulators)
                .cloned()
                .collect(),
            _ => job.hosts.clone(),
        }
    }

    fn host(&self, name: &str) -> &Host {
        self.hosts
            .iter()
            .find(|host| host.capacity.host == name)
            .expect("`run` checked each job's hosts")
    }

    /// Lets each waiting job, in line order, ask the line until none starts
    /// or has a device shut down; whether any did.
    fn admit(&mut self) -> Result<bool> {
        let mut any = false;
        while self.admit_one()? {
            any = true;
        }
        Ok(any)
    }

    /// The first change the line makes: the first waiting job, in line order,
    /// that starts or has an idle device shut down for its memory.
    fn admit_one(&mut self) -> Result<bool> {
        let ledger = self.ledger();
        for waiter in &ledger.waiting {
            let index = waiter.pid as usize;
            let job = &self.jobs[index];
            let hosts = self.hosts_of(index);
            if hosts.is_empty() {
                // The build's first step has not run, so the build has no
                // checkout yet.
                continue;
            }
            let capacities: Vec<Capacity> = hosts
                .iter()
                .map(|name| self.host(name).capacity.clone())
                .collect();
            let now: Vec<HostNow> = capacities
                .iter()
                .map(|capacity| {
                    let host = self.host(&capacity.host);
                    let mut memory = host.memory.clone();
                    memory.measured.gradle_running = self.gradle.contains(&capacity.host);
                    HostNow::new(
                        capacity,
                        &ledger,
                        memory,
                        (self.devices_now(host), 0, 0),
                        self.rule,
                    )
                })
                .collect();
            let preferred = job.warm.as_ref().and_then(|name| self.warm.get(name));
            let request = Request {
                job: job.kind,
                standing: Standing::waits(job.priority),
                booking: &job.booking,
                busy_at_most: job.busy_at_most,
                memory: job.memory,
                things: job.things,
                hosts: &capacities,
                preferred: preferred.map(String::as_str),
                steps: match &job.build {
                    BuildPart::First(steps) => steps,
                    _ => &[],
                },
            };
            let mine = (waiter.priority, waiter.joined, waiter.pid, waiter.number);
            let shows_windows_alone =
                |name: &str, draws: bool| self.shows_windows_alone(name, draws);
            let left_free = match job.leaves_window_host {
                true => reservations::host_left_free(&capacities, &ledger, &shows_windows_alone)?,
                false => None,
            };
            let around = Around {
                left_free,
                queued: &BTreeMap::new(),
                paused: false,
            };
            match reservations::decide(&request, mine, &ledger, &now, &around, &mut SimThings)? {
                Decision::Starts(placed) => {
                    let (host, cores, device) = (placed.host, placed.cores, placed.holds);
                    drop(now);
                    self.start(index, (host, cores), device);
                    return Ok(true);
                }
                Decision::Waits {
                    looks, shut_down, ..
                } => {
                    if let Some((host, device)) = shut_down.first() {
                        let (host, device) = (host.name().to_string(), device.name.clone());
                        drop(now);
                        self.shut_down(&host, &device);
                        return Ok(true);
                    }
                    drop(now);
                    let now = self.now;
                    if let Some(in_line) = self.line.iter_mut().find(|in_line| in_line.job == index)
                    {
                        in_line.clock.look(now, &looks);
                        in_line.looks = looks;
                    }
                }
            }
        }
        Ok(false)
    }

    /// Starts the job of <index> on <host> with <cores>, in <device> when it
    /// runs in one.
    fn start(&mut self, index: usize, (host, cores): (String, u32), device: Option<String>) {
        let at = self
            .line
            .iter()
            .position(|in_line| in_line.job == index)
            .expect("a job that starts waits in line");
        let mut in_line = self.line.remove(at);
        in_line.clock.look(self.now, &[]);
        let job = &self.jobs[index];
        if let Some(name) = &device {
            let devices = self.devices.entry(host.clone()).or_default();
            match devices.iter_mut().find(|known| known.name == *name) {
                Some(known) => known.booted = true,
                None => devices.push(Device {
                    name: name.clone(),
                    booted: true,
                    idle_since: None,
                }),
            }
        }
        if let Some(name) = &job.warm {
            self.warm.insert(name.clone(), host.clone());
        }
        if job.things.gradle {
            self.gradle.insert(host.clone());
        }
        self.holding.push(Holding {
            job: index,
            asked_ms: in_line.asked_ms,
            waits: in_line.clock.waits(),
            started_ms: self.now,
            host,
            cores,
            device,
            before_ms: job.before_ms as f64,
            stretch: 0,
            left: 1.0,
            busy_ms: 0.0,
            alone_ms: 0.0,
        });
    }

    /// Shuts down the idle device <device> of <host>.
    fn shut_down(&mut self, host: &str, device: &str) {
        if let Some(found) = self
            .devices
            .get_mut(host)
            .into_iter()
            .flatten()
            .find(|known| known.name == device)
        {
            found.booted = false;
            self.host_runs
                .get_mut(host)
                .expect("every host has its run")
                .shutdowns += 1;
        }
    }

    /// Moves the clock one tick: each running job does what its share of its
    /// host's cores lets it, each that finishes ends, and each host's figures
    /// count the tick.
    fn tick(&mut self) -> Result<()> {
        let dt = TICK_MS as f64;
        let waited_for: Vec<String> = self
            .line
            .iter()
            .flat_map(|in_line| self.hosts_of(in_line.job))
            .collect();
        for host in self.hosts {
            let name = &host.capacity.host;
            let cores = f64::from(host.capacity.cores);
            let background = host.background_at(self.now).min(cores);
            let free = (cores - background).max(FLOOR_CORES);
            let widths: Vec<(usize, f64)> = self
                .holding
                .iter()
                .enumerate()
                .filter(|(_, holding)| holding.host == *name)
                .filter_map(|(at, holding)| Some((at, holding.width(&self.jobs[holding.job])?)))
                .collect();
            let wanted: f64 = widths.iter().map(|(_, width)| width).sum();
            let share = if wanted > free { free / wanted } else { 1.0 };
            for holding in self
                .holding
                .iter_mut()
                .filter(|holding| holding.host == *name)
            {
                if holding.before_ms > 0.0 {
                    holding.before_ms -= dt;
                }
            }
            for (at, _) in &widths {
                let holding = &mut self.holding[*at];
                let job = &self.jobs[holding.job];
                advance(holding, job, share, dt);
            }
            let used = (background + wanted * share).min(cores);
            let run = self
                .host_runs
                .get_mut(name)
                .expect("every host has its run");
            let quarter = self.now - self.now.rem_euclid(super::QUARTER_MS);
            let sum = run.quarters.entry(quarter).or_default();
            sum.0 += used;
            sum.1 += 1;
            if waited_for.contains(name) {
                run.while_waited.0 += used;
                run.while_waited.1 += 1;
            }
        }
        self.now += TICK_MS;
        let (done, going): (Vec<Holding>, Vec<Holding>) = std::mem::take(&mut self.holding)
            .into_iter()
            .partition(|holding| holding.done(&self.jobs[holding.job]));
        self.holding = going;
        let ended = !done.is_empty();
        for holding in done {
            self.end(holding);
        }
        let freed = self.rule.tracks_cpu && self.track_cpu();
        if ended || freed {
            self.admit()?;
        }
        Ok(())
    }

    /// Sets each running job's reservation to the cores it keeps busy now
    /// with its host to itself, rounded up, at least 1 and at most its host's
    /// cores, from the start of its run on; whether any reservation shrank,
    /// which frees cores for the line.
    fn track_cpu(&mut self) -> bool {
        let mut shrank = false;
        for at in 0..self.holding.len() {
            let holding = &self.holding[at];
            let Some(width) = holding.width(&self.jobs[holding.job]) else {
                continue;
            };
            let host_cores = self.host(&holding.host).capacity.cores;
            let cores = (width.ceil() as u32).clamp(1, host_cores);
            shrank |= cores < holding.cores;
            self.holding[at].cores = cores;
        }
        shrank
    }

    /// Ends <holding>'s job now: its device stays booted and idle, and the
    /// jobs that follow it ask after their gaps.
    fn end(&mut self, holding: Holding) {
        if let Some(name) = &holding.device
            && let Some(device) = self
                .devices
                .get_mut(&holding.host)
                .into_iter()
                .flatten()
                .find(|known| known.name == *name)
        {
            device.idle_since = Some(self.now);
        }
        for (follower, gap_ms) in self.followers.remove(&holding.job).into_iter().flatten() {
            self.arrivals
                .entry(self.now + gap_ms.max(0))
                .or_default()
                .push(follower);
        }
        self.ran[holding.job] = Some(Ran {
            waits: holding.waits,
            asked_ms: holding.asked_ms,
            started_ms: holding.started_ms,
            ended_ms: self.now,
            host: holding.host,
            busy_ms: holding.busy_ms,
            alone_ms: holding.alone_ms,
        });
    }
}

/// Runs <holding>'s work for <dt> milliseconds at its host's <share> of the
/// cores it would keep busy alone (`Holding::width`), from stretch to
/// stretch, counting the time it took and the time it would have taken with
/// its host to itself.
fn advance(holding: &mut Holding, job: &Job, share: f64, dt: f64) {
    let mut left = dt;
    while left > 0.0 && holding.stretch < job.work.len() {
        let stretch = job.work[holding.stretch];
        // How long the rest of the stretch takes alone and here: a stretch
        // of CPU work takes its CPU time over the cores it keeps busy.
        let alone = match stretch.cpu_ms > 0.0 {
            true => holding.left * stretch.cpu_ms / holding.rate(job, stretch),
            false => holding.left * stretch.wall_ms,
        };
        let here = match stretch.cpu_ms > 0.0 {
            true => alone / share,
            false => alone,
        };
        let spent = here.min(left);
        holding.left -= holding.left * spent / here;
        holding.busy_ms += spent;
        holding.alone_ms += spent * alone / here;
        left -= spent;
        // Within a nanosecond of its end, the stretch is done: the shares of it
        // left, multiplied tick by tick, gather float error.
        if here - spent < 1e-6 {
            holding.stretch += 1;
            holding.left = 1.0;
        }
    }
}

/// <ms>, milliseconds since 1970, in nanoseconds.
fn nanos(ms: i64) -> u128 {
    (ms.max(0) as u128) * 1_000_000
}

#[cfg(test)]
#[path = "sim_tests.rs"]
mod tests;
