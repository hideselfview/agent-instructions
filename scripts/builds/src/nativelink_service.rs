//! The NativeLink service that runs every Bazel action: on this Mac the
//! server (the CAS, the action cache and the scheduler), and on every Mac one
//! worker, each a LaunchAgent in the logged-in desktop session (gui/<uid>),
//! so a worker's actions reach the window server and the simulators. A host
//! reaches the server over the cable: each Mac runs a relay (relay.py), on
//! this Mac from the cable's address to 127.0.0.1, on a host from 127.0.0.1
//! to this Mac's cable address, so the server listens on 127.0.0.1 alone and
//! starts whether or not the cable is up, and on a host the connections come
//! from Apple's Python, which macOS's local network privacy lets reach the
//! cable from a LaunchAgent, where it refuses the NativeLink binary.
//!
//! `builds install` installs the server, this Mac's relay and its worker, and
//! `builds host setup-here` a host's relay and worker (`install`). The files
//! are scripts/builds/nativelink/: the scripts, the configs' and the job's
//! templates, which builds holds in its program.
//!
//! The programs: the NativeLink release (`VERSION`) and the scripts go in one
//! folder of the services' folders (service_program.rs),
//! `~/.local/lib/builds-services/nativelink/<version>-<scripts' hash>/`,
//! which an install writes once and never writes over. Each job runs Apple's
//! bash on `run.sh` through the link `current` beside the folders, which
//! names the folder of this builds, and run.sh runs the binary of the folder
//! it is in. launchd keeps a code requirement for a job's program, which
//! goes stale when the program's file is replaced; bash's file never is, so
//! the job's file never changes with the folder, and a new folder takes
//! effect at each process's next start. Once every job runs the new folder,
//! the install removes the others.
//!
//! The configs (`server_config`, `worker_config`) are in the service's
//! folder on the build volume (`root`), with the stores, the work folders and
//! the logs. A worker's config gives it a slot for each core of its Mac, the
//! `simulator` count that builds keeps booted there (simulator_devices.rs)
//! and a `display` count of 0. An install restarts a job only when its job
//! file, its config, the folder `current` names or, for the worker, the
//! installed Xcodes changed. It never stops a worker that runs an action: it
//! holds the worker's lock (`run/worker.hold`), which run.sh waits for before
//! it starts a worker, sends the worker SIGINT, on which NativeLink takes no
//! new action and exits once its running ones end, waits for it to exit, and
//! loads the new job before it lets the lock go. No worker starts without
//! the entrypoint, action-entry.sh: its config names it, and a worker that
//! ran an action without it would write wrong results into the shared action
//! cache.
//!
//! Once this Mac's jobs run and the server answers, the install writes the
//! client settings, the `.bazelrc` lines of the `remote` config, to `READY`
//! in the service's folder, which `builds bazel` reads.

use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::fail;
use crate::fail::{Context, Result};
use crate::host_platform::Os;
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

/// The server's port for clients and its port for workers, on 127.0.0.1.
pub const CLIENT_PORT: u16 = 50051;
pub const WORKER_PORT: u16 = 50061;

const GIB: u64 = 1 << 30;
/// The stores' caps, each evicting the least recently used first: the
/// server's CAS and action cache, and each worker's copy of the inputs. At
/// 30 GiB the CAS evicted blobs that running builds still needed, so on
/// 2026-12-10 it went to 50 GiB, evicting down to 45, while this Mac had
/// 59 GiB free; the cleanup layer of the Bazel plan sizes it again. Action
/// results are about a kilobyte each.
const CAS_MAX_BYTES: u64 = 50 * GIB;
const CAS_EVICT_BYTES: u64 = 5 * GIB;
const AC_MAX_BYTES: u64 = 2 * GIB;
const WORKER_CAS_MAX_BYTES: u64 = 10 * GIB;
const WORKER_CAS_EVICT_BYTES: u64 = GIB;

/// The `display` count every worker offers until a worker that runs only
/// while its Mac can show windows takes the window actions.
const DISPLAY: usize = 0;

/// The name of the service's programs' folder (service_program.rs).
const SERVICE: &str = "nativelink";

/// The link beside the program folders that names this builds' folder.
const CURRENT: &str = "current";

const RUN: &str = include_str!("../nativelink/run.sh");
const ACTION_ENTRY: &str = include_str!("../nativelink/action-entry.sh");

/// The scripts of the program folder: each one's name, text and whether it
/// is executable.
const SCRIPTS: [(&str, &str, bool); 5] = [
    ("run.sh", RUN, true),
    ("action-entry.sh", ACTION_ENTRY, true),
    (
        "action-footprint.py",
        include_str!("../nativelink/action-footprint.py"),
        false,
    ),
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

/// The name of the service's folder on the build volume, which is none of
/// the volume's repos (places.rs `is_reserved_name`).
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
    Worker,
}

impl Role {
    pub const ALL: [Role; 3] = [Role::Server, Role::Relay, Role::Worker];

    pub fn word(self) -> &'static str {
        match self {
            Role::Server => "server",
            Role::Relay => "relay",
            Role::Worker => "worker",
        }
    }

    /// The job's label in launchd.
    pub fn label(self) -> &'static str {
        match self {
            Role::Server => "local.nativelink-server",
            Role::Relay => "local.nativelink-relay",
            Role::Worker => "local.nativelink-worker",
        }
    }

    fn manager(self) -> Manager {
        Manager {
            os: Os::Mac,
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
            Role::Worker => &[
                "nativelink",
                "run.sh",
                "action-entry.sh",
                "action-footprint.py",
            ],
        }
    }
}

/// What the service runs on the Mac where builds installs it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Here {
    /// builds' name of this Mac: `local`, or the host's name in `builds host
    /// list`. The worker's id starts with it.
    pub host: String,
    /// The worker's slots: the cores it offers ([`slots`]).
    pub slots: usize,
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
    /// This Mac runs the server, and with hosts a relay that listens on
    /// <relay>, its address on the cable to them.
    Server { relay: Option<Ipv4Addr> },
    /// A host, whose relay carries its connections to the server at
    /// <scheduler>, this Mac's address on the cable, from which this Mac
    /// runs builds on the host over ssh.
    Host { scheduler: Ipv4Addr },
}

impl Here {
    /// This Mac: its cores, the devices builds keeps booted here and its
    /// address on the cable to the hosts.
    pub fn this_mac(places: &Places, system: &System) -> Result<Here> {
        let rule = crate::reservations::Rule::live(places)?;
        Ok(Here {
            host: crate::host::LOCAL.to_string(),
            slots: slots(cores()),
            simulators: crate::simulator_devices::kept_on(places, crate::host::LOCAL, &rule)?,
            signing: true,
            place: Place::Server {
                relay: facing_hosts(places, system)?,
            },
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
            Place::Host { scheduler } => jobs.push((
                Role::Relay,
                vec![Ipv4Addr::LOCALHOST.to_string(), scheduler.to_string()],
            )),
        }
        jobs.push((Role::Worker, Vec::new()));
        jobs
    }
}

/// This machine's cores.
pub fn cores() -> usize {
    std::thread::available_parallelism().map_or(1, |n| n.get())
}

/// The share of a Mac's cores, in percent, that its worker offers; the rest
/// run the agents' sessions, Bazel's servers and the person's apps. It starts
/// low, and the action log shows when to raise it.
const SHARE_PERCENT: usize = 70;

/// The cores the worker of a Mac with <cores> cores offers, rounded to the
/// nearest: 10 of 14, 7 of 10.
pub fn slots(cores: usize) -> usize {
    ((cores * SHARE_PERCENT + 50) / 100).max(1)
}

/// The key of the program folder: the release and a hash of the scripts it
/// holds, so the folder's name changes exactly when what it holds does.
pub fn program_key() -> String {
    use sha2::Digest;
    let mut hash = sha2::Sha256::new();
    for (_, script, _) in SCRIPTS {
        hash.update(script.len().to_le_bytes());
        hash.update(script.as_bytes());
    }
    let hex = format!("{:x}", hash.finalize());
    format!("{VERSION}-{}", &hex[..12])
}

/// The job file of <role>, which runs `<link>/run.sh <root> <role> <words>`
/// through Apple's bash and logs what it prints before run.sh opens its log.
pub fn job_text(role: Role, words: &[String], link: &Path, root: &Path) -> String {
    let arguments: String = [
        "/bin/bash".to_string(),
        link.join("run.sh").display().to_string(),
    ]
    .into_iter()
    .chain([root.display().to_string(), role.word().to_string()])
    .chain(words.iter().cloned())
    .map(|word| format!("    <string>{}</string>\n", xml_text(&word)))
    .collect();
    JOB.replace("@LABEL@", role.label())
        .replace("@ARGUMENTS@", &arguments)
        .replace(
            "@LOG@",
            &xml_text(
                &root
                    .join(format!("logs/{}.launchd.log", role.word()))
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

/// The worker's config for <here>, its folders under <root> and its
/// entrypoint in the program folder <programs>.
pub fn worker_config(root: &Path, programs: &Path, here: &Here) -> String {
    WORKER
        .replace("@ROOT@", &root.display().to_string())
        .replace("@PROGRAMS@", &programs.display().to_string())
        .replace("@HOST@", &here.host)
        .replace("@SLOTS@", &here.slots.to_string())
        .replace("@SIMULATORS@", &here.simulators.to_string())
        .replace("@DISPLAY@", &DISPLAY.to_string())
        .replace("@SIGNING@", if here.signing { "1" } else { "0" })
        .replace("@WORKER_CAS_MAX_BYTES@", &WORKER_CAS_MAX_BYTES.to_string())
        .replace(
            "@WORKER_CAS_EVICT_BYTES@",
            &WORKER_CAS_EVICT_BYTES.to_string(),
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
         build:remote --remote_timeout=3600\n\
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

/// The address of the Mac that ran this command over ssh, from
/// <connection>, the value of SSH_CONNECTION (`client port server port`).
pub fn ssh_client(connection: &str) -> Result<Ipv4Addr> {
    let client = connection.split_whitespace().next().unwrap_or("");
    client.parse().context(|| {
        format!(
            "SSH_CONNECTION is {connection:?}, which names no IPv4 address of the Mac that runs the NativeLink server: builds runs host setup-here over ssh from that Mac"
        )
    })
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
/// and loaded again only when it changed. On this Mac it then writes `READY`.
pub fn install(places: &Places, system: &System, here: &Here) -> Result<()> {
    let root = root(places);
    let mut dirs = vec![
        root.join("conf"),
        root.join("logs"),
        root.join("run"),
        root.join("worker"),
    ];
    if matches!(here.place, Place::Server { .. }) {
        dirs.push(root.join("server"));
    }
    for dir in &dirs {
        std::fs::create_dir_all(dir).context(|| format!("creating {}", dir.display()))?;
    }
    let home = places.home.as_path();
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
        Place::Host { .. } => false,
    };
    let inputs = worker_inputs(&folder, &root)?;
    let started = std::fs::read_to_string(root.join("run/worker.started")).unwrap_or_default();
    let xcodes_changed = started.trim() != inputs.trim();
    let worker_changed = write(
        &root.join("conf/worker.json5"),
        &worker_config(&root, &folder, here),
    )?;
    let jobs = here.jobs();
    for role in Role::ALL {
        if !jobs.iter().any(|(wanted, _)| *wanted == role) {
            remove_job(places, system, role)?;
        }
    }
    let programs_dir = crate::service_program::programs_dir(home, SERVICE);
    let mut changed = switched || server_changed || worker_changed;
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
        let reloaded = match role {
            Role::Worker => {
                let restart = program_changed || worker_changed || xcodes_changed;
                if xcodes_changed && !worker_changed && !program_changed {
                    note(
                        "the installed Xcodes differ from those the NativeLink worker read when it started",
                    );
                }
                reload_worker(places, system, here, &path, file_changed, restart)?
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
    if matches!(here.place, Place::Server { .. }) {
        wait_for_port(CLIENT_PORT)?;
        let ready = ready_file(places);
        if crate::install::write_if_changed(&ready, &ready_text(xcode_build(&inputs)?))? {
            note(format!(
                "wrote {}: the NativeLink service runs",
                ready.display()
            ));
        }
    }
    if !changed {
        note(format!(
            "NativeLink {VERSION} already runs this builds' programs and configs; nothing reloaded"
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

/// Fills the program folder <dir>: the release's binary, checked against
/// its sha256, and the scripts.
fn fill(dir: &Path) -> Result<()> {
    note(format!(
        "downloading NativeLink {VERSION} into {}",
        dir.display()
    ));
    crate::download::unpack_member(URL, "nativelink", dir, &format!("NativeLink {VERSION}"))?;
    let binary = dir.join("nativelink");
    let bytes = std::fs::read(&binary).context(|| format!("reading {}", binary.display()))?;
    let sha = {
        use sha2::Digest;
        format!("{:x}", sha2::Sha256::digest(&bytes))
    };
    if sha != BINARY_SHA256 {
        fail!("the nativelink in {URL} has the sha256 {sha}, not {BINARY_SHA256}");
    }
    crate::whole_file::write_executable(&binary, &bytes)?;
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

/// Loads the worker's job from <path> when the file changed or launchd has
/// not loaded it, or restarts the worker when <restart>, never stopping an
/// action: holds the worker's lock, drains the running worker and waits for
/// it to exit, loads the job, and lets the lock go, so the next worker
/// starts. Returns whether it loaded or restarted the worker.
fn reload_worker(
    places: &Places,
    system: &System,
    here: &Here,
    path: &Path,
    file_changed: bool,
    restart: bool,
) -> Result<bool> {
    let manager = Role::Worker.manager();
    let job = manager.read_job(system, places.uid)?;
    if !(file_changed || restart || job.is_none()) {
        return Ok(false);
    }
    let hold = crate::flock::lock_creating(&root(places).join("run/worker.hold"), libc::LOCK_EX)?;
    if let Some(pid) = job.as_ref().and_then(crate::sccache::Job::running_pid) {
        drain(places, system, here, pid)?;
    }
    if file_changed || job.is_none() {
        if manager.read_job(system, places.uid)?.is_some() {
            manager.stop(system, places.uid)?;
        }
        manager.start(system, places.uid, path)?;
        note(format!("loaded {}", Role::Worker.label()));
    } else {
        note(format!("restarted {}", Role::Worker.label()));
    }
    drop(hold);
    Ok(true)
}

/// Sends the worker with <pid> SIGINT, on which it takes no new action and
/// exits once its running actions end, and waits for it to exit. Says how
/// many actions it waits for.
fn drain(places: &Places, system: &System, here: &Here, pid: u32) -> Result<()> {
    let running = crate::nativelink_workers::read(Ipv4Addr::LOCALHOST, WORKER_PORT)
        .ok()
        .and_then(|workers| {
            workers
                .into_iter()
                .find(|worker| worker.is_of(&here.host))
                .map(|worker| worker.running_actions)
        });
    note(match running {
        Some(count) => format!(
            "waiting for the NativeLink worker to finish its {}, then loading its new job",
            crate::text::counted(count as usize, "running action", "running actions")
        ),
        None => "waiting for the NativeLink worker to finish its running actions, then loading its new job".to_string(),
    });
    run(
        system,
        Program::Launchctl,
        &[
            "kill",
            "SIGINT",
            &format!("gui/{}/{}", places.uid, Role::Worker.label()),
        ],
    )?;
    let start = Instant::now();
    let mut said = start;
    while alive(pid) {
        if said.elapsed() >= Duration::from_secs(300) {
            note(format!(
                "still waiting for the NativeLink worker (pid {pid}) to finish its running actions, for {} minutes",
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
        let pid = job.as_ref().and_then(crate::sccache::Job::running_pid);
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
                root(places)
                    .join(format!("logs/{}.log", role.word()))
                    .display()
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
    let Some(pid) = job.as_ref().and_then(crate::sccache::Job::running_pid) else {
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

/// Waits until the server accepts a connection on 127.0.0.1:<port>.
fn wait_for_port(port: u16) -> Result<()> {
    let start = Instant::now();
    let address = std::net::SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    while std::net::TcpStream::connect_timeout(&address, Duration::from_secs(1)).is_err() {
        if start.elapsed() >= START_LIMIT {
            fail!(
                "the NativeLink server accepts no connection on {address} {} seconds after it started",
                START_LIMIT.as_secs()
            );
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    Ok(())
}

/// The script that `builds fix` runs on each Mac: for the server's and the
/// worker's job, each that launchd has loaded from its file in
/// ~/Library/LaunchAgents but that runs no process, as when launchd stopped
/// starting it again, it unloads the job and loads it again, and prints one
/// line. It prints nothing when every job runs.
pub const REVIVE_SCRIPT: &str = r#"uid=$(id -u)
for role in server worker; do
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
        let Ok(probe) = probe else { continue };
        if probe.platform.os != Os::Mac {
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
