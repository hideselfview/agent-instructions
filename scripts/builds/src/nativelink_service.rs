//! The NativeLink service that runs every Bazel action: on one Mac the
//! server (the CAS, the action cache and the scheduler), and on every Mac two
//! workers, each a LaunchAgent in the logged-in desktop session (gui/<uid>),
//! so a worker's actions reach the window server and the simulators: the
//! Mac's worker, and its display worker, which runs one action at a time
//! that asks for `display` and takes one only while the Mac can show windows.
//! Neither takes an action while its Mac's memory pressure is above normal:
//! NativeLink runs `builds worker-precondition` (worker_precondition.rs) before
//! a worker takes each action. While no worker takes an action, it waits in the
//! scheduler's queue.
//!
//! `builds host nativelink-server <name>` records which Mac runs the server
//! (nativelink_server.rs): this Mac (`local`), which runs it with no record, or a
//! recorded host. The other Macs reach the server over the cable: each Mac
//! runs a relay (relay.py), on the server's Mac from its cable address to
//! 127.0.0.1, on every other Mac from 127.0.0.1 to the server's Mac's cable
//! address (`Place`), so the server listens on 127.0.0.1 alone and starts
//! whether or not the cable is up, every Mac's workers and clients reach it
//! on 127.0.0.1, and on a Mac without the server the connections come from
//! Apple's Python, which macOS's local network privacy lets reach the cable
//! from a LaunchAgent, where it refuses the NativeLink binary.
//!
//! `builds install` installs this Mac's jobs, and `builds host setup-here` a
//! host's (`install`): the server on the server's Mac, and on every Mac its
//! relay and workers. A Mac that does not run the server keeps no server
//! stores: its install removes them. The files
//! are scripts/builds/nativelink/: the scripts, the configs' and the job's
//! templates, which builds holds in its program.
//!
//! The programs: the NativeLink release's binary (`VERSION`) goes in a
//! folder of its own, `~/.local/lib/builds-services/nativelink-release/<version>/`
//! (`RELEASES`), so its path changes only with the release, since macOS's
//! Developer Tools grant and its malware scans know the binary by its path.
//! The scripts go in one folder of the services' folders
//! (service_program.rs),
//! `~/.local/lib/builds-services/nativelink/<version>-<scripts' hash>/`,
//! whose `nativelink` links to the release's binary (`release_link`). An
//! install writes each folder once and never writes over it. Each job runs
//! Apple's bash on `run.sh` through the link `current` beside the folders,
//! which names the folder of this builds, and run.sh runs the binary that
//! the folder it is in links to. launchd keeps a code requirement for a job's program, which
//! goes stale when the program's file is replaced; bash's file never is, so
//! the job's file never changes with the folder, and a new folder takes
//! effect at each process's next start. Once every job runs the new folder,
//! the install removes the others.
//!
//! The configs (`server_config`, `worker_config`) are in the service's
//! folder on the build volume (`root`), with the stores, the work folders and
//! the logs; the display worker has a folder of its own there
//! (`Role::folder`), so run.sh runs it as it runs the Mac's worker. The
//! Mac's worker gets a slot for each core it offers ([`slots`]), the
//! `simulator` count that builds keeps booted there (simulator_devices.rs)
//! and a `display` count of 0; the display worker one slot, the Mac's other
//! cores as its `cpu_count`, no simulator and a `display` count of 1. An
//! install restarts a job only when its job file, its config, the folder
//! `current` names or, for a worker, the installed Xcodes changed. It never
//! stops a worker that runs an action: it holds the worker's lock
//! (`run/worker.hold` in its folder), which run.sh waits for before it
//! starts a worker, sends the worker SIGINT, on which NativeLink tells the
//! scheduler to offer it nothing more (`drain_on_shutdown`) and exits once its
//! running actions end, waits for it to exit, and
//! loads the new job before it lets the lock go. No worker starts without
//! the entrypoint, action-entry.sh, which runs each action as `builds
//! worker-action` (worker_action.rs): its config names it, and a worker that
//! ran an action without it would write wrong results into the shared action
//! cache.
//!
//! The server's Mac also runs the cloud boxes' job, which `install` writes
//! there (cloud_worker/service.rs).
//!
//! Once the Mac's jobs run and its server or relay accepts connections on
//! the client port, the install writes the client settings, the `.bazelrc`
//! lines of the `remote` config, to `READY` in the service's folder.

use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::fail;
use crate::fail::{Context, Result};
use crate::output::note;
use crate::places::Places;
use crate::service_manager::{Manager, run};
use crate::system::{Program, System};

/// The NativeLink release builds runs.
pub const VERSION: &str = "1.9.4";

/// Where the release is, and the sha256 of the `nativelink` file its tarball
/// holds. To move the pin, change all three.
const URL: &str = "https://github.com/TraceMachina/nativelink/releases/download/v1.9.4/nativelink-1.9.4-aarch64-apple-darwin.tar.gz";
const BINARY_SHA256: &str = "c434321d057680526ba71626a6bb55858132014cea0f4560755942186069660b";

/// The release's x86-64 Linux build, which a cloud box runs, and the sha256 of
/// the `nativelink` file its tarball holds. To move the pin, change these with
/// the Mac's.
pub const LINUX_URL: &str = "https://github.com/TraceMachina/nativelink/releases/download/v1.9.4/nativelink-1.9.4-x86_64-unknown-linux-musl.tar.gz";
pub const LINUX_BINARY_SHA256: &str =
    "466a6825a2e24338b29678cdbb11a1c5adde7650f6e044a06585212469fce0eb";

/// The server's port for clients and its port for workers, on 127.0.0.1.
pub const CLIENT_PORT: u16 = 50051;
pub const WORKER_PORT: u16 = 50061;

const GIB: u64 = 1 << 30;
/// The stores' caps, each evicting the least recently used first: the
/// server's CAS and action cache, and each worker's copy of the inputs, whose
/// cap each Mac's worker takes from what `builds host worker-cache` records
/// (host.rs `worker_cache_gib`). The CAS is sized for m1, which runs the
/// server: its 460 GiB build volume had 55 GiB free with a CAS of 224 GiB,
/// its worker's copy at 14 GiB and its display worker's at its cap, so with
/// the CAS at 230 GiB and the worker's copy at 25 GiB the volume keeps about
/// 38 GiB free, above the floor's 30 GiB. The server keeps an
/// entry for each stored file in memory: on m1 it used 83 MB with the CAS's
/// 153,000 files (about 200 KiB each), so a full CAS of about 1,200,000 files
/// needs about 0.65 GB of m1's 16 GB, and NativeLink has no other memory cap.
/// Action results are about 4 KiB each.
const CAS_MAX_BYTES: u64 = 230 * GIB;
const CAS_EVICT_BYTES: u64 = 10 * GIB;
const AC_MAX_BYTES: u64 = 2 * GIB;
/// The cap of a Mac worker's copy of the inputs until `builds host
/// worker-cache` records another for its Mac, and the cap of each display
/// worker's.
pub const DEFAULT_WORKER_CACHE_GIB: usize = 10;
const WORKER_CAS_EVICT_BYTES: u64 = GIB;

/// The folder of the display worker under the service's folder.
const DISPLAY_FOLDER: &str = "display";

/// The name of the service's programs' folder (service_program.rs).
const SERVICE: &str = "nativelink";

/// The name of the folder of the NativeLink releases, beside the programs'
/// folder: one folder for each release, named for it, which holds its
/// binary. macOS's privacy settings and its malware scans know a program by
/// its path, so the binary's path changes only with the release, never with
/// the scripts.
const RELEASES: &str = "nativelink-release";

/// The link beside the program folders that names this builds' folder.
const CURRENT: &str = "current";

const RUN: &str = include_str!("../nativelink/run.sh");
const ACTION_ENTRY: &str = include_str!("../nativelink/action-entry.sh");

/// The scripts of the program folder: each one's name, text and whether it
/// is executable.
const SCRIPTS: [(&str, &str, bool); 4] = [
    ("run.sh", RUN, true),
    ("action-entry.sh", ACTION_ENTRY, true),
    (
        "action-summary.py",
        include_str!("../nativelink/action-summary.py"),
        false,
    ),
    ("relay.py", include_str!("../nativelink/relay.py"), false),
];
const JOB: &str = include_str!("../nativelink/agent.plist.in");
const SERVER: &str = include_str!("../nativelink/server.json5.in");
const WORKER: &str = include_str!("../nativelink/worker.json5.in");

/// How long an install waits for a job it started to run.
const START_LIMIT: Duration = Duration::from_secs(30);

/// The name of the service's folder on the build volume.
pub const FOLDER: &str = "nativelink";

/// The service's folder on the build volume: configs, logs, stores, the
/// workers' folders and `READY`.
pub fn root(places: &Places) -> PathBuf {
    places.root.join(FOLDER)
}

/// The file whose presence says the service runs, holding the client
/// settings.
pub fn ready_file(places: &Places) -> PathBuf {
    root(places).join("READY")
}

/// One process of the service.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Server,
    Relay,
    /// The Mac's worker, which takes every action that asks for no display.
    Worker,
    /// The worker that takes the actions that show windows, one at a time,
    /// only while the Mac can show them.
    DisplayWorker,
}

impl Role {
    pub const ALL: [Role; 4] = [Role::Server, Role::Relay, Role::Worker, Role::DisplayWorker];

    pub fn word(self) -> &'static str {
        match self {
            Role::Server => "server",
            Role::Relay => "relay",
            Role::Worker => "worker",
            Role::DisplayWorker => "display-worker",
        }
    }

    /// The job's label in launchd.
    pub fn label(self) -> &'static str {
        match self {
            Role::Server => "local.nativelink-server",
            Role::Relay => "local.nativelink-relay",
            Role::Worker => "local.nativelink-worker",
            Role::DisplayWorker => "local.nativelink-display-worker",
        }
    }

    /// The roles that run actions.
    pub const WORKERS: [Role; 2] = [Role::Worker, Role::DisplayWorker];

    /// The folder of the role's process in the service's folder <root>: its
    /// config, its logs and its lock, and a worker's stores and work folder.
    /// The display worker has one of its own.
    pub fn folder(self, root: &Path) -> PathBuf {
        match self {
            Role::DisplayWorker => root.join(DISPLAY_FOLDER),
            _ => root.to_path_buf(),
        }
    }

    /// What run.sh runs for the role: the display worker is a worker in a
    /// folder of its own.
    fn process(self) -> &'static str {
        match self {
            Role::DisplayWorker => Role::Worker.word(),
            role => role.word(),
        }
    }

    /// The role's log, which run.sh writes, in <root>.
    pub fn log(self, root: &Path) -> PathBuf {
        self.folder(root)
            .join(format!("logs/{}.log", self.process()))
    }

    /// The name of <host>'s worker of this role, which the scheduler's id of
    /// the worker starts with (nativelink_workers.rs `Worker::is_of`).
    pub fn worker_name(self, host: &str) -> String {
        match self {
            Role::DisplayWorker => format!("{host}-display"),
            _ => host.to_string(),
        }
    }

    fn manager(self) -> Manager {
        Manager {
            label: self.label(),
        }
    }

    /// The job's file, relative to the home folder.
    pub fn job_file(self) -> String {
        format!("Library/LaunchAgents/{}.plist", self.label())
    }

    /// The files of the program folder that the role's processes run. A
    /// new folder restarts a role only when one of these differs, so a
    /// change to the worker's scripts drains the worker and leaves the
    /// server, and the actions every worker runs for it, alone.
    fn files(self) -> &'static [&'static str] {
        match self {
            Role::Server => &["nativelink", "run.sh"],
            Role::Relay => &["run.sh", "relay.py"],
            Role::Worker | Role::DisplayWorker => &["nativelink", "run.sh", "action-entry.sh"],
        }
    }
}

/// What the service runs on the Mac where builds installs it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Here {
    /// builds' name of this Mac: `local`, or the host's name in `builds host
    /// list`. The workers' ids start with it.
    pub host: String,
    /// The Mac's cores, which its workers offer ([`slots`]).
    pub cores: usize,
    /// The share of them, in percent, that the Mac's worker offers.
    pub core_share: usize,
    /// The cap, in GiB, of the Mac's worker's copy of the actions' inputs.
    pub worker_cache_gib: usize,
    /// The simulator devices the worker's actions may use at once.
    pub simulators: usize,
    /// Whether the Mac's keychain holds the person's signing identity, so
    /// actions that sign with it run here: this Mac's, and no host's.
    pub signing: bool,
    pub place: Place,
}

/// Where the Mac is in the service.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    /// The Mac runs the server, and with other Macs a relay that listens on
    /// <relay>, its address on the cable to them.
    Server { relay: Option<Ipv4Addr> },
    /// The Mac's relay carries its connections to the server's Mac at
    /// <server>, that Mac's address on the cable.
    Client { server: Ipv4Addr },
}

impl Place {
    /// The place of the Mac named <name> (`local` or a recorded host) under
    /// the record of the server's Mac (nativelink_server.rs).
    pub fn of(places: &Places, system: &System, name: &str) -> Result<Place> {
        let server = crate::nativelink_server::host(places)?;
        let local = crate::host::LOCAL;
        Ok(match (name == local, server == name) {
            (true, true) => Place::Server {
                relay: facing_hosts(places, system)?,
            },
            (false, true) => Place::Server {
                relay: Some(host_address(&crate::host::named(places, name)?)?),
            },
            (true, false) => Place::Client {
                server: host_address(&crate::host::named(places, &server)?)?,
            },
            (false, false) if server == local => Place::Client {
                server: facing(system, host_address(&crate::host::named(places, name)?)?)?,
            },
            (false, false) => Place::Client {
                server: host_address(&crate::host::named(places, &server)?)?,
            },
        })
    }

    /// The words of `builds host setup-here` that give a host this place.
    pub fn words(&self) -> String {
        match self {
            Place::Server {
                relay: Some(address),
            } => {
                format!(" --nativelink-server {address} --nativelink-serves")
            }
            Place::Server { relay: None } => " --nativelink-serves".to_string(),
            Place::Client { server } => format!(" --nativelink-server {server}"),
        }
    }

    /// The place that `builds host setup-here --nativelink-server <address>
    /// [--nativelink-serves]` gives this host.
    pub fn of_args(args: &crate::args::Args) -> Result<Place> {
        let serves = args.switch("nativelink-serves");
        let address =
            match args.value("nativelink-server")? {
                Some(address) => Some(address.parse().context(|| {
                    format!("--nativelink-server needs an IPv4 address, not {address}")
                })?),
                None => None,
            };
        match (address, serves) {
            (address, true) => Ok(Place::Server { relay: address }),
            (Some(server), false) => Ok(Place::Client { server }),
            (None, false) => {
                fail!("--worker needs --nativelink-server <address> or --nativelink-serves")
            }
        }
    }
}

impl Here {
    /// This Mac: its cores, the devices builds keeps booted here and its
    /// place in the service.
    pub fn this_mac(places: &Places, system: &System) -> Result<Here> {
        Ok(Here {
            host: crate::host::LOCAL.to_string(),
            cores: cores(),
            core_share: crate::host::core_share(places, crate::host::LOCAL)?,
            worker_cache_gib: crate::host::worker_cache_gib(places, crate::host::LOCAL)?,
            simulators: crate::simulator_devices::kept_on(places, crate::host::LOCAL)?,
            signing: true,
            place: Place::of(places, system, crate::host::LOCAL)?,
        })
    }

    /// The jobs the Mac runs, each with the words run.sh takes after its
    /// role.
    pub fn jobs(&self) -> Vec<(Role, Vec<String>)> {
        let mut jobs = Vec::new();
        match self.place {
            Place::Server { relay } => {
                jobs.push((Role::Server, Vec::new()));
                if let Some(listen) = relay {
                    jobs.push((
                        Role::Relay,
                        vec![listen.to_string(), Ipv4Addr::LOCALHOST.to_string()],
                    ));
                }
            }
            Place::Client { server } => jobs.push((
                Role::Relay,
                vec![Ipv4Addr::LOCALHOST.to_string(), server.to_string()],
            )),
        }
        jobs.push((Role::Worker, Vec::new()));
        jobs.push((Role::DisplayWorker, Vec::new()));
        jobs
    }
}

/// This machine's cores.
pub fn cores() -> usize {
    std::thread::available_parallelism().map_or(1, |n| n.get())
}

/// The share of a Mac's cores, in percent, that its worker offers until
/// `builds host core-share` records another (host.rs `core_share`); the rest
/// run the agents' sessions, Bazel's servers and the person's apps.
pub const DEFAULT_CORE_SHARE: usize = 70;

/// The cores the worker of a Mac with <cores> cores offers at <share>
/// percent, rounded to the nearest: 10 of 14 and 7 of 10 at 70.
pub fn slots(cores: usize, share: usize) -> usize {
    ((cores * share + 50) / 100).max(1)
}

/// The cores the display worker of a Mac with <cores> cores offers to its
/// one action: those the Mac's worker leaves at <share> percent, 4 of 14 and
/// 3 of 10 at 70, and at least one.
pub fn display_cores(cores: usize, share: usize) -> usize {
    cores.saturating_sub(slots(cores, share)).max(1)
}

/// Where the program folder's `nativelink` links to, relative to the
/// folder: the release's binary in its folder (`RELEASES`).
pub fn release_link() -> String {
    format!("../../{RELEASES}/{VERSION}/nativelink")
}

/// The key of the program folder: the release and a hash of the scripts and
/// the link it holds, so the folder's name changes exactly when what it
/// holds does.
pub fn program_key() -> String {
    use sha2::Digest;
    let mut hash = sha2::Sha256::new();
    for (_, script, _) in SCRIPTS {
        hash.update(script.len().to_le_bytes());
        hash.update(script.as_bytes());
    }
    hash.update(release_link().as_bytes());
    let hex = format!("{:x}", hash.finalize());
    format!("{VERSION}-{}", &hex[..12])
}

/// The job file of <role>, which runs `<link>/run.sh <folder> <process>
/// <words>` through Apple's bash, with the role's folder in the service's
/// folder <root> and what run.sh runs for it (`Role::folder`,
/// `Role::process`), and logs what it prints before run.sh opens its log.
pub fn job_text(role: Role, words: &[String], link: &Path, root: &Path) -> String {
    let folder = role.folder(root);
    let arguments: String = [
        "/bin/bash".to_string(),
        link.join("run.sh").display().to_string(),
    ]
    .into_iter()
    .chain([folder.display().to_string(), role.process().to_string()])
    .chain(words.iter().cloned())
    .map(|word| format!("    <string>{}</string>\n", xml_text(&word)))
    .collect();
    JOB.replace("@LABEL@", role.label())
        .replace("@ARGUMENTS@", &arguments)
        .replace(
            "@LOG@",
            &xml_text(
                &folder
                    .join(format!("logs/{}.launchd.log", role.process()))
                    .display()
                    .to_string(),
            ),
        )
}

fn xml_text(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// The server's config, its stores under <root>.
pub fn server_config(root: &Path) -> String {
    SERVER
        .replace("@ROOT@", &root.display().to_string())
        .replace("@CAS_MAX_BYTES@", &CAS_MAX_BYTES.to_string())
        .replace("@CAS_EVICT_BYTES@", &CAS_EVICT_BYTES.to_string())
        .replace("@AC_MAX_BYTES@", &AC_MAX_BYTES.to_string())
}

/// The `pool` of the Mac's worker, which every action asks for through the
/// remote config's defaults (`ready_text`) unless its target asks for the
/// display worker's.
pub const MAIN_POOL: &str = "main";

/// The `pool` of the display worker, which a target that shows windows asks
/// for with `display` 1.
pub const DISPLAY_POOL: &str = "display";

/// The lines of worker.json5.in that only a Mac worker's config has: the
/// precondition (`builds worker-precondition` reads macOS's memory pressure
/// and windows), the Xcodes, the build volume and the simulators.
const MAC_PRECONDITION: &str = "        experimental_precondition_script: \"@BUILDS@ worker-precondition@PRECONDITION_ARGS@\",\n";
const DIRECTORY_CACHE: &str = "        directory_cache: { cache_root: \"@ROOT@/worker/directory-cache\", max_entries: 10000, experimental_subtree_caching: true, experimental_clone_executables: true },\n";
const MAC_XCODE_BUILD: &str = "          xcode_build: { values: [\"${NL_XCODE_BUILD}\"] },\n";
const MAC_XCODES: &str = "          NL_XCODES: \"from_environment\",\n";
const MAC_BUILD_VOLUME: &str = "          NL_BUILD_ROOT: { value: \"@BUILD_ROOT@\" },\n          NL_SIMULATORS: { value: \"@SIMULATORS@\" },\n";

/// The platform properties a worker's config states, apart from its name and
/// its cores.
#[derive(Clone, Copy, Debug)]
pub struct Platform {
    /// Its `OSFamily`.
    pub os: &'static str,
    /// The CPU as the worker states it in `cpu_arch`.
    pub arch: &'static str,
    pub pool: &'static str,
    /// Whether its Mac or box holds the person's signing identity.
    pub signing: bool,
    pub simulators: usize,
    pub display: usize,
}

/// What a worker's config states, which worker.json5.in's placeholders hold.
struct WorkerValues<'a> {
    /// The folder of the worker's stores and work.
    root: &'a Path,
    logs: &'a Path,
    /// The folder of the entrypoint.
    programs: &'a Path,
    builds: &'a Path,
    name: &'a str,
    host: &'a str,
    platform: Platform,
    slots: &'a str,
    cpu_count: &'a str,
    store_max_bytes: u64,
    store_evict_bytes: u64,
    /// Whether the worker places each action's inputs from a cache of whole
    /// directories.
    directory_cache: bool,
    /// What only a Mac worker states; None for a Linux worker.
    mac: Option<MacValues<'a>>,
}

struct MacValues<'a> {
    build_root: &'a Path,
    precondition_args: &'a str,
}

/// The value of the `signing` property of a worker whose Mac or box holds the
/// person's signing identity when <signing>.
pub fn signing_value(signing: bool) -> &'static str {
    if signing { "1" } else { "0" }
}

/// <template>, which is worker.json5.in or some of its lines, filled with
/// <values>.
fn fill_worker(template: &str, values: &WorkerValues) -> String {
    let [precondition, xcode_build, xcodes, build_volume] = match values.mac {
        Some(_) => [
            MAC_PRECONDITION,
            MAC_XCODE_BUILD,
            MAC_XCODES,
            MAC_BUILD_VOLUME,
        ],
        None => [""; 4],
    };
    let mut text = template
        .replace("@PRECONDITION@\n", precondition)
        .replace("@XCODE_BUILD@\n", xcode_build)
        .replace("@XCODES@\n", xcodes)
        .replace("@BUILD_VOLUME@\n", build_volume)
        .replace(
            "@DIRECTORY_CACHE@\n",
            if values.directory_cache {
                DIRECTORY_CACHE
            } else {
                ""
            },
        );
    if let Some(mac) = &values.mac {
        text = text
            .replace("@PRECONDITION_ARGS@", mac.precondition_args)
            .replace("@BUILD_ROOT@", &mac.build_root.display().to_string());
    }
    text.replace("@ROOT@", &values.root.display().to_string())
        .replace("@LOGS@", &values.logs.display().to_string())
        .replace("@PROGRAMS@", &values.programs.display().to_string())
        .replace("@NAME@", values.name)
        .replace("@HOST@", values.host)
        .replace("@OS@", values.platform.os)
        .replace("@ARCH@", values.platform.arch)
        .replace("@SLOTS@", values.slots)
        .replace("@CPU_COUNT@", values.cpu_count)
        .replace("@SIMULATORS@", &values.platform.simulators.to_string())
        .replace("@DISPLAY@", &values.platform.display.to_string())
        .replace("@POOL@", values.platform.pool)
        .replace("@SIGNING@", signing_value(values.platform.signing))
        .replace("@BUILDS@", &values.builds.display().to_string())
        .replace(
            "@WORKER_CAS_MAX_BYTES@",
            &values.store_max_bytes.to_string(),
        )
        .replace(
            "@WORKER_CAS_EVICT_BYTES@",
            &values.store_evict_bytes.to_string(),
        )
}

/// The config of <here>'s worker of <role>, its folders in its folder in the
/// service's folder <root> (`Role::folder`), its log of actions in <root>,
/// and its entrypoint in the program folder <programs>. The entrypoint runs
/// each action with <builds> (`builds worker-action`), and the precondition
/// runs it too (`builds worker-precondition`).
pub fn worker_config(
    role: Role,
    root: &Path,
    programs: &Path,
    here: &Here,
    builds: &Path,
) -> String {
    let folder = role.folder(root);
    let cache_gib = match role {
        Role::DisplayWorker => DEFAULT_WORKER_CACHE_GIB,
        _ => here.worker_cache_gib,
    };
    let (slots, cpu_count, simulators, display, pool, precondition_args) = match role {
        Role::DisplayWorker => (
            1,
            display_cores(here.cores, here.core_share),
            0,
            1,
            DISPLAY_POOL,
            format!(" {}", crate::worker_precondition::WINDOWS),
        ),
        _ => (
            slots(here.cores, here.core_share),
            slots(here.cores, here.core_share),
            here.simulators,
            0,
            MAIN_POOL,
            String::new(),
        ),
    };
    let template: String = WORKER
        .split_inclusive('\n')
        .filter(|line| !line.starts_with("//!"))
        .collect();
    fill_worker(
        &template,
        &WorkerValues {
            root: &folder,
            logs: &root.join("logs"),
            programs,
            builds,
            name: &role.worker_name(&here.host),
            host: &here.host,
            platform: Platform {
                os: "macos",
                arch: "arm64",
                pool,
                signing: here.signing,
                simulators,
                display,
            },
            slots: &slots.to_string(),
            cpu_count: &cpu_count.to_string(),
            store_max_bytes: cache_gib as u64 * GIB,
            store_evict_bytes: WORKER_CAS_EVICT_BYTES,
            directory_cache: role == Role::Worker && here.host == crate::host::LOCAL,
            mac: Some(MacValues {
                build_root: root
                    .parent()
                    .expect("the service's folder is in the build root"),
                precondition_args: &precondition_args,
            }),
        },
    )
}

/// The folder of a Linux worker's stores, work and logs, whose `opt` folder
/// holds its programs and config (cloud-worker/setup.sh).
const LINUX_ROOT: &str = "/var/lib/builds";

/// The size of a cloud box's local store, on its 400 GiB cache volume
/// (cloud-worker/stack.yaml's `VolumeSize`). The worker also keeps an
/// executable copy of each stored file that an action takes as an executable
/// input, in the store's `cas.exec` folder, whose size `max_bytes` does not
/// count; NativeLink deletes a copy when it evicts the copy's file, so the
/// copies are at most as large as the store. The box has no APFS clones to
/// make them free, as a Mac's `directory_cache` does. The store and its
/// copies, twice 160 GiB, leave the 393 GiB that ext4 gives about 73 GiB for
/// the running actions' folders and the 30 GiB free-space floor. With a
/// 300 GiB store the copies grew to 122 GiB in two hours and filled the
/// volume.
const CLOUD_STORE_BYTES: u64 = 160 * GIB;

/// The config of cloud box <number>'s worker, `cloud-<number>`, which reaches
/// the scheduler and the store through the SSH tunnel's forwards on the box's
/// 127.0.0.1. The box's boot script (cloud-worker/stack.yaml) sets its slots
/// in `NL_SLOTS` from the instance's cores. The config is worker.json5.in
/// without its comments and the lines that only a Mac worker has.
pub fn cloud_worker_config(number: usize) -> String {
    let name = crate::cloud_worker::worker_name(number);
    let template: String = WORKER
        .split_inclusive('\n')
        .filter(|line| !line.trim_start().starts_with("//"))
        .collect();
    let root = Path::new(LINUX_ROOT);
    let programs = root.join("opt/bin");
    let config = fill_worker(
        &template,
        &WorkerValues {
            root,
            logs: &root.join("logs"),
            programs: &programs,
            builds: &programs.join("builds"),
            name: &name,
            host: &name,
            platform: crate::cloud_worker::PLATFORM,
            // `max_inflight_tasks` is a number, which NativeLink reads from a
            // variable only when it is a string; `cpu_count`'s value is quoted
            // already.
            slots: "\"${NL_SLOTS}\"",
            cpu_count: "${NL_SLOTS}",
            store_max_bytes: CLOUD_STORE_BYTES,
            store_evict_bytes: CLOUD_STORE_BYTES / 10,
            directory_cache: false,
            mac: None,
        },
    );
    format!(
        "// The NativeLink worker {name}, which builds renders (nativelink_service.rs).\n{config}"
    )
}

/// The client settings that `READY` holds: the `.bazelrc` lines of the
/// `remote` config, whose `xcode_build` is <xcode_build>, the build of the
/// Xcode the workers run.
pub fn ready_text(xcode_build: &str) -> String {
    format!(
        "# Written by builds install (nativelink_service.rs): the remote config for the NativeLink service.\n\
         build:remote --remote_executor=grpc://127.0.0.1:{CLIENT_PORT}\n\
         build:remote --remote_instance_name=main\n\
         build:remote --remote_default_exec_properties=OSFamily=macos\n\
         build:remote --remote_default_exec_properties=cpu_arch=arm64\n\
         build:remote --remote_default_exec_properties=xcode_build={xcode_build}\n\
         build:remote --remote_default_exec_properties=cpu_count=1\n\
         build:remote --remote_default_exec_properties=pool={MAIN_POOL}\n\
         build:remote --remote_timeout=3600\n\
         build:remote --remote_retries=30\n\
         build:remote --remote_retry_max_delay=10s\n\
         build:remote --jobs=64\n\
         build:remote --remote_local_fallback=false\n\
         build:remote --spawn_strategy=remote\n"
    )
}

/// The build of the first Xcode in <inputs>, what `run.sh worker --inputs`
/// prints: the one xcode-select names.
pub fn xcode_build(inputs: &str) -> Result<&str> {
    match inputs
        .lines()
        .find_map(|line| line.strip_prefix("xcode ")?.split_whitespace().next())
    {
        Some(build) => Ok(build),
        None => fail!("run.sh found no Xcode: {inputs:?}"),
    }
}

/// The address and subnet mask that `networksetup -getinfo` printed for a
/// network service, when it has an IPv4 address.
pub fn parse_service_info(text: &str) -> Option<(Ipv4Addr, Ipv4Addr)> {
    let field = |key: &str| {
        text.lines()
            .find_map(|line| line.strip_prefix(key)?.trim().parse::<Ipv4Addr>().ok())
    };
    Some((field("IP address:")?, field("Subnet mask:")?))
}

/// Is <address> on the subnet of <own> with <mask>?
pub fn same_subnet(own: Ipv4Addr, mask: Ipv4Addr, address: Ipv4Addr) -> bool {
    u32::from(own) & u32::from(mask) == u32::from(address) & u32::from(mask)
}

/// This Mac's address on the network of <address>, from the settings of its
/// network services, which keep a cable's address while the cable is down.
pub fn facing(system: &System, address: Ipv4Addr) -> Result<Ipv4Addr> {
    let listed = output(system, Program::Networksetup, &["-listallnetworkservices"])?;
    // The first line explains the asterisk that marks a disabled service.
    for service in listed.lines().skip(1) {
        let service = service.trim_start_matches('*');
        let info = output(system, Program::Networksetup, &["-getinfo", service])?;
        if let Some((own, mask)) = parse_service_info(&info)
            && same_subnet(own, mask, address)
        {
            return Ok(own);
        }
    }
    fail!("no network service of this Mac has an address on the network of {address}")
}

/// The IPv4 address of <host>'s ssh target.
pub fn host_address(host: &crate::host::Host) -> Result<Ipv4Addr> {
    let Some(target) = &host.target else {
        fail!("{} is this Mac, not a host", crate::host::LOCAL);
    };
    let machine = target
        .rsplit_once('@')
        .map_or(target.as_str(), |(_, machine)| machine);
    machine.parse().context(|| {
        format!(
            "host {} is at {machine}, not an IPv4 address on a cable, which its NativeLink worker reaches the server over",
            host.name
        )
    })
}

/// This Mac's address that every recorded host reaches it at, or None with
/// no host. Fails when the hosts are on different networks of this Mac,
/// since the relay listens on one address.
pub fn facing_hosts(places: &Places, system: &System) -> Result<Option<Ipv4Addr>> {
    let mut addresses = Vec::new();
    for host in crate::host::read_remote(places)? {
        let address = facing(system, host_address(&host)?)?;
        if !addresses.contains(&address) {
            addresses.push(address);
        }
    }
    match addresses[..] {
        [] => Ok(None),
        [address] => Ok(Some(address)),
        _ => fail!(
            "the hosts reach this Mac at more than one address ({}), and the NativeLink relay listens on one",
            addresses
                .iter()
                .map(Ipv4Addr::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

/// What <program> <args> printed; fails with what it said when it fails.
fn output(system: &System, program: Program, args: &[&str]) -> Result<String> {
    let name = program.name();
    let output = system
        .command(program)?
        .args(args)
        .output()
        .context(|| format!("running {name}"))?;
    if !output.status.success() {
        fail!(
            "{name} {} failed ({}): {}",
            args.join(" "),
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Installs the service on this machine as <here> says, as the module doc
/// says: the program folder, the link, the configs and the jobs, each written
/// and loaded again only when it changed. It then writes `READY`.
pub fn install(places: &Places, system: &System, here: &Here) -> Result<()> {
    let root = root(places);
    let mut dirs = Vec::new();
    for role in Role::WORKERS {
        for dir in ["conf", "logs", "run", "worker"] {
            dirs.push(role.folder(&root).join(dir));
        }
    }
    if matches!(here.place, Place::Server { .. }) {
        dirs.push(root.join("server"));
    }
    for dir in &dirs {
        std::fs::create_dir_all(dir).context(|| format!("creating {}", dir.display()))?;
    }
    let home = places.home.as_path();
    let releases = crate::service_program::hold(home, RELEASES)?;
    releases.put_folder(VERSION, fill_release)?;
    let programs = crate::service_program::hold(home, SERVICE)?;
    let key = program_key();
    let folder = programs.put_folder(&key, fill)?;
    let link = crate::service_program::programs_dir(home, SERVICE).join(CURRENT);
    let switched = point(&link, &key)?;
    if switched {
        note(format!(
            "NativeLink's jobs run {} from their next start",
            folder.display()
        ));
    }
    let server_changed = match here.place {
        Place::Server { .. } => write(&root.join("conf/server.json5"), &server_config(&root))?,
        Place::Client { .. } => false,
    };
    let inputs = worker_inputs(&folder, &root)?;
    let builds = home.join(".local/bin/builds");
    let programs_dir = crate::service_program::programs_dir(home, SERVICE);
    let jobs = here.jobs();
    // For each worker: whether its config changed, and whether the installed
    // Xcodes differ from those it read when it started. A worker whose job
    // file, config, Xcodes and files are the same keeps running, with a
    // config that names the folder it runs from, so a change to another
    // role's script, such as the relay's, restarts no worker. Any other
    // worker restarts, from the new folder its new config names.
    let mut workers = Vec::new();
    for (role, words) in &jobs {
        if !Role::WORKERS.contains(role) {
            continue;
        }
        let role = *role;
        let own = role.folder(&root);
        let file = own.join("conf/worker.json5");
        let started = std::fs::read_to_string(own.join("run/worker.started")).unwrap_or_default();
        let xcodes_changed = started.trim() != inputs.trim();
        let job_same = std::fs::read_to_string(home.join(role.job_file())).ok()
            == Some(job_text(role, words, &link, &root));
        let stays = match running_folder(places, system, role, &programs_dir)? {
            Some(old) if job_same && !xcodes_changed && runs_the_same(role, &old, &folder)? => {
                std::fs::read_to_string(&file).ok()
                    == Some(worker_config(role, &root, &old, here, &builds))
            }
            _ => false,
        };
        let config = !stays && write(&file, &worker_config(role, &root, &folder, here, &builds))?;
        workers.push((role, config, xcodes_changed));
    }
    for role in Role::ALL {
        if !jobs.iter().any(|(wanted, _)| *wanted == role) {
            remove_job(places, system, role)?;
        }
    }
    let mut changed = switched || server_changed || workers.iter().any(|(_, config, _)| *config);
    // The folders of the jobs that keep running, which stay on disk.
    let mut kept = vec![key.clone()];
    // The worker first: it finishes its running actions before it reloads,
    // which a restart of the server or the relay would cut off.
    for (role, words) in jobs.iter().rev() {
        let path = home.join(role.job_file());
        let dir = path.parent().expect("a job file has a folder");
        std::fs::create_dir_all(dir).context(|| format!("creating {}", dir.display()))?;
        let file_changed =
            crate::install::write_if_changed(&path, &job_text(*role, words, &link, &root))?;
        changed |= file_changed;
        let running = running_folder(places, system, *role, &programs_dir)?;
        let program_changed = match &running {
            Some(old) => !runs_the_same(*role, old, &folder)?,
            None => true,
        };
        let reloaded = match workers.iter().find(|(worker, _, _)| worker == role) {
            Some(&(_, config_changed, xcodes_changed)) => {
                let restart = program_changed || config_changed || xcodes_changed;
                if xcodes_changed && !config_changed && !program_changed {
                    note(format!(
                        "the installed Xcodes differ from those {} read when it started",
                        role.label()
                    ));
                }
                reload_worker(places, system, here, *role, &path, file_changed, restart)?
            }
            _ => {
                let restart = program_changed || (*role == Role::Server && server_changed);
                load(places, system, *role, &path, file_changed, restart)?
            }
        };
        changed |= reloaded;
        if reloaded {
            wait_running(places, system, *role, &folder)?;
        } else if let Some(old) = running
            && let Some(name) = old.file_name()
        {
            kept.push(name.to_string_lossy().into_owned());
        }
    }
    let kept: Vec<&str> = kept.iter().map(String::as_str).collect();
    programs.remove_others(&kept)?;
    // Every job starts its binary through `current`, and a job whose binary
    // changed restarted above, so no job starts an older release again; a
    // process that runs one keeps its binary after the folder goes.
    releases.remove_others(&[VERSION])?;
    if matches!(here.place, Place::Client { .. }) {
        remove_server_stores(&root)?;
    }
    wait_for_port(CLIENT_PORT)?;
    let ready = ready_file(places);
    if crate::install::write_if_changed(&ready, &ready_text(xcode_build(&inputs)?))? {
        note(format!(
            "wrote {}: the NativeLink service runs",
            ready.display()
        ));
    }
    if !changed {
        note(format!(
            "NativeLink {VERSION} already runs this builds' programs and configs; nothing reloaded"
        ));
    }
    // After `READY`, so that a failure here leaves the builds running.
    crate::cloud_worker::service::install(
        places,
        system,
        matches!(here.place, Place::Server { .. }),
    )
}

/// Removes the server's config and stores from the service's folder <root>
/// of a Mac that does not run the server, as when the server moved to
/// another Mac (nativelink_server.rs): no process reads them.
fn remove_server_stores(root: &Path) -> Result<()> {
    let config = root.join("conf/server.json5");
    if crate::whole_file::remove_if_present(&config)? {
        note(format!("removed {}", config.display()));
    }
    let stores = root.join("server");
    if stores.exists() {
        std::fs::remove_dir_all(&stores).context(|| format!("removing {}", stores.display()))?;
        note(format!(
            "removed {}: another Mac runs the NativeLink server",
            stores.display()
        ));
    }
    Ok(())
}

/// Writes <text> to <file> when it holds something else; returns whether it
/// wrote.
fn write(file: &Path, text: &str) -> Result<bool> {
    let wrote = crate::install::write_if_changed(file, text)?;
    if wrote {
        note(format!("wrote {}", file.display()));
    }
    Ok(wrote)
}

/// Fills the program folder <dir>: the scripts, and `nativelink`, a link to
/// the release's binary (`release_link`).
fn fill(dir: &Path) -> Result<()> {
    let link = dir.join("nativelink");
    std::os::unix::fs::symlink(release_link(), &link)
        .context(|| format!("linking {}", link.display()))?;
    for (name, text, executable) in SCRIPTS {
        let path = dir.join(name);
        if executable {
            crate::whole_file::write_executable(&path, text)?;
        } else {
            crate::whole_file::write(&path, text)?;
        }
    }
    Ok(())
}

/// Fills the release's folder <dir> with its binary, checked against its
/// sha256.
fn fill_release(dir: &Path) -> Result<()> {
    note(format!(
        "downloading NativeLink {VERSION} into {}",
        dir.display()
    ));
    crate::download::unpack_member(URL, "nativelink", dir, &format!("NativeLink {VERSION}"))?;
    let binary = dir.join("nativelink");
    let bytes = crate::download::checked(&binary, URL, BINARY_SHA256)?;
    crate::whole_file::write_executable(&binary, &bytes)
}

/// Points the link <link> at the folder <key> beside it; returns whether it
/// changed it. The new link replaces the old one by a rename.
fn point(link: &Path, key: &str) -> Result<bool> {
    if std::fs::read_link(link).is_ok_and(|target| target == Path::new(key)) {
        return Ok(false);
    }
    let staged = link.with_file_name(format!(".{CURRENT}.{}", crate::text::staged_suffix()));
    std::os::unix::fs::symlink(key, &staged)
        .context(|| format!("linking {} to {key}", staged.display()))?;
    std::fs::rename(&staged, link)
        .context(|| format!("moving {} to {}", staged.display(), link.display()))?;
    Ok(true)
}

/// What `run.sh worker --inputs` of the program folder <folder> prints: the
/// installed Xcodes, which the worker reads when it starts.
fn worker_inputs(folder: &Path, root: &Path) -> Result<String> {
    let output = std::process::Command::new("/bin/bash")
        .arg(folder.join("run.sh"))
        .arg(root)
        .args(["worker", "--inputs"])
        .output()
        .context(|| "running run.sh worker --inputs".to_string())?;
    if !output.status.success() {
        fail!(
            "run.sh worker --inputs failed ({}): {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Loads <role>'s job from <path> when the file changed or launchd has not
/// loaded it, or restarts it when <restart>; returns whether it did either.
fn load(
    places: &Places,
    system: &System,
    role: Role,
    path: &Path,
    file_changed: bool,
    restart: bool,
) -> Result<bool> {
    let manager = role.manager();
    let loaded = manager.read_job(system, places.uid)?.is_some();
    if file_changed || !loaded {
        if loaded {
            manager.stop(system, places.uid)?;
        }
        manager.start(system, places.uid, path)?;
        note(format!("loaded {}", role.label()));
        return Ok(true);
    }
    if restart {
        run(
            system,
            Program::Launchctl,
            &[
                "kickstart",
                "-k",
                &format!("gui/{}/{}", places.uid, role.label()),
            ],
        )?;
        note(format!("restarted {}", role.label()));
        return Ok(true);
    }
    Ok(false)
}

/// Loads the job of the worker of <role> from <path> when the file changed
/// or launchd has not loaded it, or restarts the worker when <restart>,
/// never stopping an action: holds the worker's lock, drains the running
/// worker and waits for it to exit, loads the job, and lets the lock go, so
/// the next worker starts. Returns whether it loaded or restarted the
/// worker.
fn reload_worker(
    places: &Places,
    system: &System,
    here: &Here,
    role: Role,
    path: &Path,
    file_changed: bool,
    restart: bool,
) -> Result<bool> {
    let manager = role.manager();
    let job = manager.read_job(system, places.uid)?;
    if !(file_changed || restart || job.is_none()) {
        return Ok(false);
    }
    let hold = crate::flock::lock_creating(
        &role.folder(&root(places)).join("run/worker.hold"),
        libc::LOCK_EX,
    )?;
    if let Some(pid) = job
        .as_ref()
        .and_then(crate::service_manager::Job::running_pid)
    {
        drain(places, system, here, role, pid)?;
    }
    if file_changed || job.is_none() {
        if manager.read_job(system, places.uid)?.is_some() {
            manager.stop(system, places.uid)?;
        }
        manager.start(system, places.uid, path)?;
        note(format!("loaded {}", role.label()));
    } else {
        note(format!("restarted {}", role.label()));
    }
    drop(hold);
    Ok(true)
}

/// Sends <here>'s worker of <role>, with <pid>, SIGINT, on which it takes
/// no new action and exits once its running actions end, and waits for it
/// to exit. Says how many actions it waits for.
fn drain(places: &Places, system: &System, here: &Here, role: Role, pid: u32) -> Result<()> {
    let running = crate::nativelink_workers::read(Ipv4Addr::LOCALHOST, WORKER_PORT)
        .ok()
        .and_then(|workers| {
            workers
                .into_iter()
                .find(|worker| worker.is_of(&role.worker_name(&here.host)))
                .map(|worker| worker.running_actions)
        });
    let label = role.label();
    note(match running {
        Some(count) => format!(
            "waiting for {label} to finish its {}, then loading its new job",
            crate::text::counted(count as usize, "running action", "running actions")
        ),
        None => {
            format!("waiting for {label} to finish its running actions, then loading its new job")
        }
    });
    run(
        system,
        Program::Launchctl,
        &["kill", "SIGINT", &format!("gui/{}/{label}", places.uid)],
    )?;
    let start = Instant::now();
    let mut said = start;
    while alive(pid) {
        if said.elapsed() >= Duration::from_secs(300) {
            note(format!(
                "still waiting for {label} (pid {pid}) to finish its running actions, for {} minutes",
                start.elapsed().as_secs() / 60
            ));
            said = Instant::now();
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Ok(())
}

/// Does the process <pid> still run?
fn alive(pid: u32) -> bool {
    // Signal 0 checks the process without signalling it.
    unsafe { libc::kill(pid as libc::pid_t, 0) == 0 }
}

/// Unloads <role>'s job and removes its file, when this Mac has one but
/// runs no such job, as a relay on this Mac with no hosts.
fn remove_job(places: &Places, system: &System, role: Role) -> Result<()> {
    let manager = role.manager();
    if manager.read_job(system, places.uid)?.is_some() {
        manager.stop(system, places.uid)?;
        note(format!("unloaded {}", role.label()));
    }
    let path = places.home.join(role.job_file());
    if crate::whole_file::remove_if_present(&path)? {
        note(format!("removed {}", path.display()));
    }
    Ok(())
}

/// Waits until <role>'s job runs a process, and for the server and the
/// worker one of the program folder <folder>; fails after `START_LIMIT`,
/// naming the job's log.
fn wait_running(places: &Places, system: &System, role: Role, folder: &Path) -> Result<()> {
    let start = Instant::now();
    let manager = role.manager();
    loop {
        let job = manager.read_job(system, places.uid)?;
        let pid = job
            .as_ref()
            .and_then(crate::service_manager::Job::running_pid);
        if let Some(pid) = pid
            && (role == Role::Relay || runs_from(pid, folder)?)
        {
            return Ok(());
        }
        if start.elapsed() >= START_LIMIT {
            fail!(
                "{} does not run NativeLink from {} {} seconds after builds loaded it ({}); its log is {}",
                role.label(),
                folder.display(),
                START_LIMIT.as_secs(),
                job.map_or("not loaded".to_string(), |job| job.text()),
                role.log(&root(places)).display()
            );
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// Does the process <pid> run a program of <folder>?
/// The program folder that <role>'s running process runs from, when it
/// runs: the folder under <programs_dir> that the process's arguments name,
/// or those of its children (the relay's run.sh runs relay.py as a child).
fn running_folder(
    places: &Places,
    system: &System,
    role: Role,
    programs_dir: &Path,
) -> Result<Option<PathBuf>> {
    let job = role.manager().read_job(system, places.uid)?;
    let Some(pid) = job
        .as_ref()
        .and_then(crate::service_manager::Job::running_pid)
    else {
        return Ok(None);
    };
    let children = std::process::Command::new("pgrep")
        .args(["-P", &pid.to_string()])
        .output()
        .context(|| "running pgrep".to_string())?;
    let mut pids = vec![pid.to_string()];
    pids.extend(
        String::from_utf8_lossy(&children.stdout)
            .split_whitespace()
            .map(str::to_string),
    );
    for pid in pids {
        let output = std::process::Command::new("ps")
            .args(["-o", "args=", "-p", &pid])
            .output()
            .context(|| "running ps".to_string())?;
        if let Some(folder) = folder_in(&String::from_utf8_lossy(&output.stdout), programs_dir) {
            return Ok(Some(folder));
        }
    }
    Ok(None)
}

/// The program folder under <programs_dir> that a word of <args> names a
/// file in, other than the `current` link.
pub fn folder_in(args: &str, programs_dir: &Path) -> Option<PathBuf> {
    args.split_whitespace().find_map(|word| {
        let rest = Path::new(word).strip_prefix(programs_dir).ok()?;
        let name = rest.components().next()?.as_os_str();
        (name != CURRENT && rest.components().count() > 1).then(|| programs_dir.join(name))
    })
}

/// Whether the program folders <old> and <new> hold the same files for
/// <role>. A file missing from <old> counts as different.
pub fn runs_the_same(role: Role, old: &Path, new: &Path) -> Result<bool> {
    for name in role.files() {
        let Ok(before) = std::fs::read(old.join(name)) else {
            return Ok(false);
        };
        let after = std::fs::read(new.join(name))
            .context(|| format!("reading {}", new.join(name).display()))?;
        if before != after {
            return Ok(false);
        }
    }
    Ok(true)
}

fn runs_from(pid: u32, folder: &Path) -> Result<bool> {
    let output = std::process::Command::new("ps")
        .args(["-o", "args=", "-p", &pid.to_string()])
        .output()
        .context(|| "running ps".to_string())?;
    let args = String::from_utf8_lossy(&output.stdout);
    Ok(args.trim_start().starts_with(&*folder.to_string_lossy()))
}

/// Waits until the server, or on a Mac without it the relay, accepts a
/// connection on 127.0.0.1:<port>.
fn wait_for_port(port: u16) -> Result<()> {
    let start = Instant::now();
    let address = std::net::SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    while std::net::TcpStream::connect_timeout(&address, Duration::from_secs(1)).is_err() {
        if start.elapsed() >= START_LIMIT {
            fail!(
                "neither the NativeLink server nor its relay accepts a connection on {address} {} seconds after the install",
                START_LIMIT.as_secs()
            );
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    Ok(())
}

/// The script that `builds fix` runs on each Mac: for the server's and the
/// workers' jobs, each that launchd has loaded from its file in
/// ~/Library/LaunchAgents but that runs no process, as when launchd stopped
/// starting it again, it unloads the job and loads it again, and prints one
/// line. It prints nothing when every job runs.
pub const REVIVE_SCRIPT: &str = r#"uid=$(id -u)
for role in server worker display-worker; do
  label=local.nativelink-$role
  plist="$HOME/Library/LaunchAgents/$label.plist"
  [ -f "$plist" ] || continue
  state=$(launchctl print "gui/$uid/$label" 2>/dev/null | awk -F' = ' '/^	state = / { print $2; exit }')
  [ -n "$state" ] && [ "$state" != running ] || continue
  launchctl bootout "gui/$uid/$label" 2>/dev/null
  n=0
  while launchctl print "gui/$uid/$label" >/dev/null 2>&1 && [ $n -lt 100 ]; do
    sleep 0.1
    n=$((n + 1))
  done
  if launchctl bootstrap "gui/$uid" "$plist" 2>/dev/null; then
    echo "loaded $label again: launchd had it loaded with no process (state $state)"
  else
    echo "$label is loaded with no process (state $state), and loading it again failed"
  fi
done
"#;

/// Runs `REVIVE_SCRIPT` on each Mac of <hosts> that answered (<probes>, in
/// the order of <hosts>), and returns its lines, each behind the Mac's name.
pub fn revive(
    ssh: &crate::host::Ssh,
    hosts: &[crate::host::Host],
    probes: &[crate::fixes::Probed],
) -> Vec<String> {
    let mut lines = Vec::new();
    for (host, probe) in hosts.iter().zip(probes) {
        if probe.is_err() {
            continue;
        }
        let place = crate::host::place(&host.name);
        match crate::host::output_at(ssh, host, REVIVE_SCRIPT, "the NativeLink jobs' check") {
            Ok(said) => lines.extend(
                said.lines()
                    .filter(|line| !line.is_empty())
                    .map(|line| format!("{place}: {line}")),
            ),
            Err(said) => lines.push(format!("{place}: {said}")),
        }
    }
    lines
}

#[cfg(test)]
#[path = "nativelink_service_tests.rs"]
mod tests;
