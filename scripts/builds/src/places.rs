//! Where everything the tool owns or tidies is, and the rules it keeps there,
//! read once from the environment. Tests build their own, in temp folders.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::fail;
use crate::fail::{Context, Result};
use crate::lane::Lane;

/// A file in a build folder written this recently may belong to a build
/// between two of its steps, holding no lock or open file: the floor, the
/// DerivedData cap, the shared caches' caps and the temporary folders leave
/// it alone.
pub const FLOOR_IDLE_MINUTES: u64 = 30;
/// The cleanup deletes a build folder whole once it is over this size while
/// no build runs in it, whatever cap the repo's `.build-dirs` gives it: with
/// no pruning inside cargo folders, old units pile up until the folder goes.
/// 20G keeps the folders of about 20 checkouts in use within the 410G that the
/// 460G build volume has above the floor and its margin, and a deleted
/// folder builds again from sccache.
pub const BUILD_FOLDER_CAP_KIB: u64 = 20 * 1024 * 1024;
/// Xcode's default DerivedData location (`install` sets it). 15G holds five
/// one-off entries of about 3 GB, more than the checkouts that run one-offs at
/// once (main and a side worktree or two); before it had a
/// cap, nine entries had piled up to 27 GB, four from worktrees already
/// removed.
pub const DERIVED_DATA_CAP_KIB: u64 = 15 * 1024 * 1024;
/// `prune` deletes a DerivedData entry nothing wrote to for this long: a day
/// of work keeps what that day's one-off runs resolved.
pub const DERIVED_DATA_IDLE_MINUTES: u64 = 1440;
/// The port `dashboard` serves on unless `--port` names another.
pub const DASHBOARD_PORT: u16 = 7787;
pub const ROOT_VARIABLE: &str = "BUILDS_ROOT";
pub const LISTS_VARIABLE: &str = "BUILDS_LISTS";
/// The variable that names a folder to stand in for the machine's temporary
/// folders, which builds' tests set: `prune` deletes old entries in them, so a
/// test's prune must not reach the machine's own.
pub const TEMP_VARIABLE: &str = "BUILDS_TEMP";
const DEFAULT_ROOT: &str = "/Volumes/Builds";

/// The build root named by BUILDS_ROOT, including a relative path as given.
pub fn build_root(setting: Option<&OsStr>) -> Result<PathBuf> {
    match setting {
        Some(path) if path.is_empty() => {
            fail!("Set {ROOT_VARIABLE} to a build root path or leave it unset.")
        }
        Some(path) => Ok(PathBuf::from(path)),
        None => Ok(PathBuf::from(DEFAULT_ROOT)),
    }
}

/// An empty BUILDS_LISTS setting leaves the lists in their usual folder.
pub fn lists_setting(setting: Option<&OsStr>) -> Option<PathBuf> {
    setting.filter(|path| !path.is_empty()).map(PathBuf::from)
}

/// macOS's own entries at the root of a volume. Nothing builds there, and
/// most are closed to the user.
pub const MACOS_ENTRIES: [&str; 8] = [
    ".DS_Store",
    ".Spotlight-V100",
    ".fseventsd",
    ".TemporaryItems",
    ".Trashes",
    ".DocumentRevisions-V100",
    ".VolumeIcon.icns",
    ".com.apple.timemachine.donotpresent",
];

/// The folder of the build volume that holds each started agent's log and
/// scratch folder.
pub const AGENTS_FOLDER: &str = "agents";

/// The start of a folder the trash is renamed to while it is emptied.
pub const EMPTYING_PREFIX: &str = ".trash-emptying.";

#[derive(Clone, Debug)]
pub struct Places {
    /// The build volume, `/Volumes/Builds` (BUILDS_ROOT).
    pub root: PathBuf,
    pub home: PathBuf,
    /// CARGO_HOME, or ~/.cargo.
    pub cargo_home: PathBuf,
    /// RUSTUP_HOME, or ~/.rustup: its `toolchains` folder holds the Rust
    /// toolchains.
    pub rustup_home: PathBuf,
    /// XDG_CACHE_HOME, or ~/.cache: where a repo's scripts install the tools
    /// that a `.build-dirs` `installed` line names.
    pub cache_home: PathBuf,
    /// The machine's shared temporary folder, where probes and stray builds
    /// land: /private/tmp on macOS, /tmp on Linux.
    pub private_tmp: PathBuf,
    /// `getconf DARWIN_USER_TEMP_DIR`, where mktemp puts things on macOS;
    /// None on Linux, whose mktemp uses the shared temporary folder.
    pub user_temp: Option<PathBuf>,
    /// This session's TMPDIR.
    pub tmpdir: Option<PathBuf>,
    pub uid: u32,
    /// The folder holding one store folder per project of the lists
    /// (BUILDS_LISTS, else `default_lists`).
    pub lists: PathBuf,
    /// The folder of the SF Mono files that the boards whose mono stack names
    /// them draw mono text in: the Mac's Terminal.app ships them
    /// (`boards::fonts`).
    pub fonts: Option<PathBuf>,
    /// The toolchain channel whose prepare lock the `builds` that started
    /// this process holds (rust_toolchain.rs `PREPARING_VARIABLE`).
    pub preparing: Option<String>,
    /// The folder of the host's token pool (token_pool.rs): `.token-pool` in
    /// the build root, whose name starts with a dot so that it is none of
    /// the volume's repos.
    pub token_pool: PathBuf,
    /// The builds program that starts helper programs under `builds token`
    /// (shots_check_program.rs): this program.
    pub builds: PathBuf,
}

impl Places {
    /// The build root of the checkout <name> of <repo>: where its build files
    /// and its build guard are (`units::GUARD`).
    pub fn checkout_root(&self, repo: impl AsRef<Path>, name: impl AsRef<Path>) -> PathBuf {
        self.root.join(repo).join(name)
    }

    pub fn from_env() -> Result<Places> {
        let home = match std::env::var_os("HOME") {
            Some(home) => PathBuf::from(home),
            None => fail!("HOME is not set"),
        };
        let root = build_root(std::env::var_os(ROOT_VARIABLE).as_deref())?;
        let cargo_home = std::env::var_os("CARGO_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".cargo"));
        let rustup_home = std::env::var_os("RUSTUP_HOME")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".rustup"));
        let cache_home = std::env::var_os("XDG_CACHE_HOME")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".cache"));
        let tmpdir = std::env::var_os("TMPDIR")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from);
        let stand_in = std::env::var_os(TEMP_VARIABLE).map(PathBuf::from);
        let lists = lists_setting(std::env::var_os(LISTS_VARIABLE).as_deref())
            .unwrap_or_else(|| default_lists(&home));
        let (private_tmp, user_temp, tmpdir) = match stand_in {
            // A TMPDIR outside the stand-in and the build volume is one of
            // the machine's own.
            Some(stand_in) => {
                let tmpdir =
                    tmpdir.filter(|tmp| tmp.starts_with(&stand_in) || tmp.starts_with(&root));
                (stand_in, None, tmpdir)
            }
            None => (
                PathBuf::from(if cfg!(target_os = "macos") {
                    "/private/tmp"
                } else {
                    "/tmp"
                }),
                darwin_user_temp_dir(),
                tmpdir,
            ),
        };
        Ok(Places {
            token_pool: root.join(".token-pool"),
            builds: crate::this_program()?,
            root,
            home,
            cargo_home,
            rustup_home,
            cache_home,
            private_tmp,
            user_temp,
            tmpdir,
            uid: unsafe { libc::getuid() },
            lists,
            fonts: cfg!(target_os = "macos").then(|| PathBuf::from(boards::fonts::TERMINAL_FONTS)),
            preparing: crate::rust_toolchain::held_channel(
                std::env::var_os(crate::rust_toolchain::PREPARING_VARIABLE).as_deref(),
            )?,
        })
    }

    /// The folder that holds the lock files `builds install` takes and one
    /// file per process that uses the stores (install_gate.rs), beside the
    /// stores' folder.
    pub fn install_dir(&self) -> PathBuf {
        self.lists.with_file_name("install")
    }

    /// The file whose first line names the rule live builds runs under
    /// (reservations.rs `Rule::live`), beside the stores' folder.
    pub fn live_rule_file(&self) -> PathBuf {
        self.lists.with_file_name("live-rule")
    }

    pub fn trash(&self) -> PathBuf {
        self.root.join(".trash")
    }

    /// The lock beside the trash (see `trash`).
    pub fn trash_lock(&self) -> PathBuf {
        self.root.join(".trash.lock")
    }

    /// Where the design systems generated for commits are kept, one folder
    /// per distinct design system (design_render.rs).
    pub fn design_system_cache(&self) -> PathBuf {
        if cfg!(target_os = "macos") {
            self.home.join("Library/Caches/builds/design-systems")
        } else {
            self.cache_home.join("builds/design-systems")
        }
    }

    /// The folders the pages of boards are built from.
    pub fn design_dirs(&self) -> boards::Folders {
        boards::Folders {
            cache: self.design_system_cache(),
            fonts: self.fonts.clone(),
            volume: self.root.clone(),
        }
    }

    /// The file `builds host setup-here` writes on a host, beside the lists
    /// folder: this Mac runs the jobs another Mac sends it, gets its `builds`
    /// from that Mac's install, and never runs install.sh.
    fn host_file(&self) -> Result<PathBuf> {
        match self.lists.parent() {
            Some(dir) => Ok(dir.join("host")),
            None => fail!(
                "the lists folder {} has no parent folder to hold the file that marks this Mac as a host",
                self.lists.display()
            ),
        }
    }

    /// Records that this Mac is a host (`host_file`).
    pub fn mark_host(&self) -> Result<()> {
        let file = self.host_file()?;
        let dir = file.parent().expect("host_file names a file in a folder");
        std::fs::create_dir_all(dir).context(|| format!("creating {}", dir.display()))?;
        std::fs::write(
            &file,
            "builds host setup-here wrote this file: this Mac is a host of builds' jobs\n",
        )
        .context(|| format!("writing {}", file.display()))
    }

    /// Is this Mac a host (`host_file`)?
    pub fn is_host(&self) -> Result<bool> {
        let file = self.host_file()?;
        match std::fs::metadata(&file) {
            Ok(_) => Ok(true),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(error) => fail!("reading {}: {error}", file.display()),
        }
    }

    pub fn derived_data(&self) -> PathBuf {
        self.root.join("DerivedData")
    }

    pub fn caches(&self) -> PathBuf {
        self.root.join("caches")
    }

    /// The folder of the build volume that the sccache server uses as its
    /// TMPDIR (service_manager.rs). Its name starts with a dot, so it is none
    /// of the volume's repos (`is_reserved_name`).
    pub fn sccache_tmp(&self) -> PathBuf {
        self.root.join(".sccache-tmp")
    }

    /// The lock on <host>'s display, which every step that opens windows on
    /// the host holds while it runs, across repos and lanes (window_lock.rs).
    pub fn app_window_lock_file(&self, host: &str) -> PathBuf {
        self.root.join(".app-windows").join(host)
    }

    /// The lock that the Gradle steps on <host> hold shared while they run
    /// (simulator_lock.rs `stop_unused`).
    pub fn app_gradle_lock_file(&self, host: &str) -> PathBuf {
        self.root.join(".app-gradle").join(host)
    }

    /// The lease on <host>'s iOS simulator device <device>, which a test or
    /// shots run of a lane that uses the simulator holds while it runs in
    /// the device, across repos and lanes (simulator_lock.rs).
    pub fn app_simulator_lock_file(&self, host: &str, device: &str) -> PathBuf {
        self.root
            .join(".app-simulators")
            .join(format!("{host}.{device}"))
    }

    /// The log of each change of <host>'s simulator devices
    /// (simulator_log.rs).
    pub fn app_simulator_log_file(&self, host: &str) -> PathBuf {
        self.root
            .join(".app-simulators")
            .join(format!("{host}.log"))
    }

    /// The states builds last saw of <host>'s simulator devices, and the
    /// devices it changes now (simulator_log.rs).
    pub fn app_simulator_seen_file(&self, host: &str) -> PathBuf {
        self.root
            .join(".app-simulators")
            .join(format!("{host}.seen"))
    }

    /// What <lane>'s build last built in <repo>'s tree <tree> (app_build.rs
    /// `Built`).
    pub fn app_built_file(&self, repo: &str, tree: &str, lane: Lane) -> PathBuf {
        self.checkout_root(repo, tree)
            .join(format!(".last-app-build-{}", lane.word()))
    }

    /// The records of the apps' builds that run now, one for each tree of
    /// each process (app_jobs.rs).
    pub fn app_jobs_dir(&self) -> PathBuf {
        self.root.join(".app-jobs")
    }

    /// Claude Code sessions' scratch folders: /private/tmp/claude-<uid>.
    pub fn scratch_base(&self) -> PathBuf {
        self.private_tmp.join(format!("claude-{}", self.uid))
    }

    /// Claude Code's record of its running sessions: one <pid>.json each,
    /// naming the session's id.
    pub fn claude_sessions(&self) -> PathBuf {
        self.home.join(".claude/sessions")
    }

    /// The folder of the agents `builds agent run` started, one folder per
    /// session with its log and its scratch folder (agent_command.rs).
    pub fn agents(&self) -> PathBuf {
        self.root.join(AGENTS_FOLDER)
    }

    /// The daemon's own folder: its socket, its log, its run records and the
    /// sizes that commands record (sizes.rs).
    pub fn daemon_dir(&self) -> PathBuf {
        self.root.join(".builds-daemon")
    }

    /// The file a running daemon holds a lock on for as long as it lives:
    /// the fact that tells a live daemon from a socket one left behind.
    pub fn daemon_lock(&self) -> PathBuf {
        self.daemon_dir().join("lock")
    }

    /// Where the daemon writes what it would print to a terminal: lost
    /// events and refused streams. Appended to across restarts.
    pub fn daemon_log(&self) -> PathBuf {
        self.daemon_dir().join("log")
    }

    /// What the last cleanup that finished recorded (cleanup.rs).
    pub fn cleanup_record(&self) -> PathBuf {
        self.daemon_dir().join("cleanup-last")
    }

    /// The build roots the last cleanup that finished left alone, one to a
    /// line, because their checkouts' `.build-dirs` did not read
    /// (cleanup.rs); no file when it left none.
    pub fn cleanup_left_alone(&self) -> PathBuf {
        self.daemon_dir().join("cleanup-left-alone")
    }

    /// The file a running cleanup holds a lock on until it ends, so that one
    /// runs at a time on this host (cleanup.rs).
    pub fn cleanup_lock(&self) -> PathBuf {
        self.daemon_dir().join("cleanup.lock")
    }

    /// The options `builds prune` asked for, which the next cleanup reads
    /// and removes (cleanup.rs).
    pub fn cleanup_request(&self) -> PathBuf {
        self.daemon_dir().join("cleanup-request")
    }

    /// The socket the daemon answers on; one daemon per root.
    pub fn daemon_socket(&self) -> PathBuf {
        self.daemon_dir().join("socket")
    }

    pub fn require_volume(&self) -> Result<()> {
        if !self.root.is_dir() {
            fail!("build volume {} is not mounted", self.root.display());
        }
        Ok(())
    }

    /// The names of the folders at the volume's root that may hold a repo's
    /// builds: every folder but the volume's own (`is_reserved_name`).
    pub fn repo_folder_names(&self) -> Result<Vec<String>> {
        let what = || format!("reading {}", self.root.display());
        let mut names = Vec::new();
        for entry in std::fs::read_dir(&self.root).context(what)? {
            let entry = entry.context(what)?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if !self.is_reserved_name(&name) && entry.path().is_dir() {
                names.push(name);
            }
        }
        Ok(names)
    }

    /// Is <dir> one of the volume's own folders (DerivedData, caches, the
    /// trash), which a repo can't be named after?
    pub fn is_reserved_name(&self, name: &str) -> bool {
        name == "DerivedData"
            || name == "caches"
            || name == "mode"
            || name == AGENTS_FOLDER
            || name == crate::web_picture::FOLDER
            || name == crate::simulator::DATA_FOLDER
            || name.starts_with('.')
    }
}

/// Where builds keeps its own data by default: macOS's Application Support
/// folder, or Linux's XDG data folder.
fn default_lists(home: &std::path::Path) -> PathBuf {
    if cfg!(target_os = "macos") {
        home.join("Library/Application Support/builds/lists")
    } else {
        std::env::var_os("XDG_DATA_HOME")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".local/share"))
            .join("builds/lists")
    }
}

#[cfg(not(target_os = "macos"))]
fn darwin_user_temp_dir() -> Option<PathBuf> {
    None
}

#[cfg(target_os = "macos")]
fn darwin_user_temp_dir() -> Option<PathBuf> {
    // _CS_DARWIN_USER_TEMP_DIR
    const NAME: libc::c_int = 65537;
    let mut buffer = vec![0u8; libc::PATH_MAX as usize];
    let length = unsafe { libc::confstr(NAME, buffer.as_mut_ptr().cast(), buffer.len()) };
    if length == 0 || length > buffer.len() {
        return None;
    }
    buffer.truncate(length - 1);
    let text = String::from_utf8(buffer).ok()?;
    Some(PathBuf::from(text.trim_end_matches('/')))
}

/// The volume's free space against the two floors under it.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct DiskSpace {
    pub free_kib: u64,
    pub floor_kib: u64,
    pub hard_floor_kib: u64,
}

/// What setup, prune and the floor go by.
#[derive(Clone, Debug)]
pub struct Rules {
    /// Under this a setup deletes idle folders and then warns. The free space
    /// a build may need: bae's iOS build is the largest single platform build
    /// (target-ios 12.2G + bae-ios/.build 4.9G fresh); another checkout
    /// building macOS at the same time (bridge 7.4G + DerivedData 5.2G) is
    /// the headroom.
    pub floor_kib: u64,
    /// The floor's deletions go on until the volume has this much more than
    /// the floor free, and prune starts them as soon as it has less. Deletions
    /// that stop at the floor itself leave the volume a GB or two above it,
    /// and the next build's writes take it under again. One bae side
    /// worktree's target fills 11-20 GB, so the margin holds the next fresh
    /// build.
    pub floor_margin_kib: u64,
    /// Under this a build fails instead of warning: the space left is about
    /// one platform build, and the main disk shares the pool, so running out
    /// would break the person's own apps too, not only the build.
    pub hard_floor_kib: u64,
    /// A build copy no build used for this many days is deleted. A coven pin
    /// bump in bae makes a new copy of everything above coven; three days
    /// keeps the copies a branch from the last few days still builds against.
    /// Before it, main's target held 93 copies of bae-core, 13 GB, going back
    /// a week.
    pub unused_days: u64,
    /// `builds fix` releases the claim of a worktree that holds nothing
    /// origin/main lacks, runs no item and had no change and no build for
    /// this many hours, and stops an item marked running there.
    pub idle_claim_hours: u64,
}

impl Rules {
    /// The free disk under which builds passes a Mac over for a job and asks
    /// it for a cleanup: the floor. `builds fix` and app build placement both
    /// read it here, so no Mac stays passed over at a level nothing cleans.
    pub fn passed_over_kib(&self) -> u64 {
        self.floor_kib
    }

    /// The free space the floor's deletions bring the volume up to: the
    /// floor and its margin.
    pub fn floor_target_kib(&self) -> u64 {
        self.floor_kib + self.floor_margin_kib
    }

    /// <free_kib> of free space against these rules' floors.
    pub fn disk_space(&self, free_kib: u64) -> DiskSpace {
        DiskSpace {
            free_kib,
            floor_kib: self.floor_kib,
            hard_floor_kib: self.hard_floor_kib,
        }
    }

    pub fn from_env() -> Result<Rules> {
        Ok(Rules {
            floor_kib: gib_from_env("BUILDS_FREE_FLOOR_GIB", 30)? * 1024 * 1024,
            floor_margin_kib: gib_from_env("BUILDS_FLOOR_MARGIN_GIB", 20)? * 1024 * 1024,
            hard_floor_kib: gib_from_env("BUILDS_HARD_FLOOR_GIB", 10)? * 1024 * 1024,
            unused_days: whole_from_env("BUILDS_UNUSED_DAYS", 3, "days")?,
            idle_claim_hours: whole_from_env("BUILDS_IDLE_CLAIM_HOURS", 2, "hours")?,
        })
    }
}

fn whole_from_env(name: &str, default: u64, unit: &str) -> Result<u64> {
    let Some(value) = std::env::var_os(name).filter(|value| !value.is_empty()) else {
        return Ok(default);
    };
    let text = value.to_string_lossy();
    match text.parse::<u64>() {
        Ok(n) if n >= 1 && text.bytes().all(|b| b.is_ascii_digit()) => Ok(n),
        _ => fail!("{name} must be a whole number of {unit}, at least 1, got '{text}'"),
    }
}

fn gib_from_env(name: &str, default: u64) -> Result<u64> {
    let Some(value) = std::env::var_os(name).filter(|value| !value.is_empty()) else {
        return Ok(default);
    };
    let text = value.to_string_lossy();
    match text.parse::<u64>() {
        Ok(n) if text.bytes().all(|b| b.is_ascii_digit()) => Ok(n),
        _ => fail!("{name} must be a whole number of GiB, got '{text}'"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_build_root_is_rejected() {
        assert!(build_root(Some(OsStr::new(""))).is_err());
    }
}
