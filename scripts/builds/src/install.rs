//! `builds install`: puts `builds` on PATH and links `builds-linker` and `builds-rustc` to builds (see the
//! `linker` and `rustc_wrapper` modules), creates the shared caches and the links to
//! them, writes the sccache config, runs the sccache server under the OS's
//! service manager (service_manager.rs),
//! points Xcode's default DerivedData at the volume, and copies the program
//! to every recorded host. `builds install` runs from a fresh build,
//! never from the installed binary (that fails: it would copy itself onto
//! itself); it changes only what differs.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::checkout::absolute_link_target;
use crate::fail;
use crate::fail::{Context, Result};
use crate::manifest::SHARED_CACHES;
use crate::output::note;
use crate::places::Places;
use crate::sccache::{Job, job_serves};
use crate::service_manager::Manager;
use crate::system::Program;
use crate::text::{human, tilde};
use crate::tool::Tool;

/// The sccache config file on a host of OS <os>, relative to $HOME: where
/// sccache reads it on every client and server start, whatever the caller's
/// environment, so the cap holds for builds that never source a shell
/// profile.
pub fn sccache_config_file(os: crate::host_platform::Os) -> &'static str {
    match os {
        crate::host_platform::Os::Mac => "Library/Application Support/Mozilla.sccache/config",
        crate::host_platform::Os::Linux => ".config/sccache/config",
    }
}

/// The sccache config file in <home>, on this machine.
pub fn sccache_config_path(home: &Path) -> PathBuf {
    home.join(sccache_config_file(crate::host_platform::Os::here()))
}

/// The config `install` writes for a cap of <cap_kib>.
fn sccache_config(cap_kib: u64) -> String {
    format!(
        "# Written by builds install.\n[cache.disk]\nsize = {}\n",
        cap_kib * 1024
    )
}

/// The lines of <text> that say something to the program reading it: not
/// blank, not a comment (`#` in TOML, `<!-- -->` in a plist). A comment once
/// named the tool's own path, and moving the tool must not count as a change
/// of settings: rewriting the plist restarts the sccache server, which fails
/// every compile in flight.
fn settings(text: &str) -> Vec<&str> {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#') && !line.starts_with("<!--"))
        .collect()
}

/// Does <text>, an sccache config, hold the cap <cap_kib>?
pub fn sccache_config_text_holds(text: &str, cap_kib: u64) -> bool {
    settings(text) == settings(&sccache_config(cap_kib))
}

/// Does the sccache config hold the cap <cap_kib>?
pub fn sccache_config_holds(home: &Path, cap_kib: u64) -> Result<bool> {
    let file = sccache_config_path(home);
    match std::fs::read_to_string(&file) {
        Ok(text) => Ok(sccache_config_text_holds(&text, cap_kib)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => fail!("reading {}: {error}", file.display()),
    }
}

/// Writes <content> to <file> unless <file> already holds the same settings;
/// returns whether it wrote.
pub(crate) fn write_if_changed(file: &Path, content: &str) -> Result<bool> {
    if let Ok(existing) = std::fs::read_to_string(file)
        && settings(&existing) == settings(content)
    {
        return Ok(false);
    }
    std::fs::write(file, content).context(|| format!("writing {}", file.display()))?;
    Ok(true)
}

/// Makes <link> (~/.gradle) a symlink to the shared cache <dir> on the
/// volume. A real directory there, from a tool that ran before the link
/// existed, is moved onto the volume whole, since it may hold the tool's own
/// settings beside the cache.
fn link_cache(dir: &Path, link: &Path, home: &Path) -> Result<()> {
    let shown = tilde(link, home);
    if link.is_symlink() {
        if absolute_link_target(link)? != dir {
            fail!(
                "{shown} points at {}, not {}; move what it holds into {}, remove the link, and run agent-instructions' install.sh again",
                std::fs::read_link(link)
                    .map(|t| t.display().to_string())
                    .unwrap_or_default(),
                dir.display(),
                dir.display()
            );
        }
        return std::fs::create_dir_all(dir).context(|| format!("creating {}", dir.display()));
    }
    if link.exists() {
        if dir.exists() {
            fail!(
                "both {shown} and {} exist; move what you need from {shown} into {}, remove {shown}, and run agent-instructions' install.sh again",
                dir.display(),
                dir.display()
            );
        }
        note(format!("moving {shown} to {}", dir.display()));
        let status = Command::new("mv")
            .arg(link)
            .arg(dir)
            .status()
            .context(|| format!("moving {shown}"))?;
        if !status.success() {
            fail!("moving {shown} to {} failed", dir.display());
        }
    } else {
        std::fs::create_dir_all(dir).context(|| format!("creating {}", dir.display()))?;
        if let Some(parent) = link.parent() {
            std::fs::create_dir_all(parent).context(|| format!("creating {}", parent.display()))?;
        }
    }
    std::os::unix::fs::symlink(dir, link).context(|| format!("linking {shown}"))?;
    note(format!("linked {shown} -> {}", dir.display()));
    Ok(())
}

/// The first executable named <name> on PATH.
pub(crate) fn on_path(name: &str) -> Option<PathBuf> {
    std::env::var_os("PATH").and_then(|path| on_path_in(name, &path))
}

/// The first executable named <name> in the folders of <path>.
pub fn on_path_in(name: &str, path: &std::ffi::OsStr) -> Option<PathBuf> {
    std::env::split_paths(path)
        .map(|dir| dir.join(name))
        .find(|candidate| crate::worktree::is_executable(candidate))
}

/// Fails when <me> is the installed binary <dest>: copying it onto itself
/// installs nothing, and the caller would think the tool just updated.
fn require_new_build(me: &Path, dest: &Path) -> Result<()> {
    if std::fs::canonicalize(dest).ok() == std::fs::canonicalize(me).ok() {
        fail!(
            "this is the installed binary ({}), so installing it changes nothing; build scripts/builds \
             (cargo build --release in agent-instructions) and run that build's `install`, or run \
             agent-instructions' install.sh, which does both",
            dest.display()
        );
    }
    Ok(())
}

/// Copies <program> to <bin>/<name> in one rename, so no hook ever finds the
/// path missing or half written while it is replaced, and a process running
/// the old file keeps that file: writing over it in place invalidates its code
/// signature and the kernel kills it.
fn put_in(bin: &Path, program: &Path, name: &str) -> Result<()> {
    let dest = bin.join(name);
    let staged = bin.join(format!(".{name}.{}", crate::text::staged_suffix()));
    std::fs::copy(program, &staged)
        .context(|| format!("copying {} to {}", program.display(), staged.display()))?;
    std::fs::rename(&staged, &dest).context(|| format!("replacing {}", dest.display()))?;
    note(format!(
        "copied {} to ~/.local/bin/{name}",
        program.display()
    ));
    Ok(())
}

/// Copies <builds>, this program, to ~/.local/bin, restarts the dashboards
/// with it and makes its links. Sets <on_path> once the copy is there, so a
/// caller whose later step fails knows which builds PATH runs.
fn put_on_path(places: &Places, builds: &Path, on_path: &Cell<bool>) -> Result<()> {
    let home = &places.home;
    let bin = crate::links::bin(home);
    std::fs::create_dir_all(&bin).context(|| format!("creating {}", bin.display()))?;
    require_new_build(builds, &bin.join("builds"))?;
    put_in(&bin, builds, "builds")?;
    on_path.set(true);
    #[cfg(target_os = "macos")]
    crate::daemon::restart::run(places)?;
    for link in crate::links::LINKS {
        link_to_builds(home, link.name)?;
    }
    Ok(())
}

/// Makes ~/.local/bin/<name> a symlink to builds, which runs as the program
/// that name stands for (`links::LINKS`).
fn link_to_builds(home: &Path, name: &str) -> Result<()> {
    let link = crate::links::path(home, name);
    if std::fs::read_link(&link).is_ok_and(|target| target == Path::new("builds")) {
        return Ok(());
    }
    match std::fs::remove_file(&link) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => fail!("removing {}: {error}", link.display()),
    }
    std::os::unix::fs::symlink("builds", &link)
        .context(|| format!("linking {} to builds", link.display()))?;
    note(format!("linked ~/.local/bin/{name} to builds"));
    Ok(())
}

/// builds' cap for the sccache cache, from the shared caches.
pub fn sccache_cap_kib() -> u64 {
    SHARED_CACHES
        .iter()
        .find_map(|cache| match (cache.name, cache.bound) {
            ("sccache", crate::manifest::Bound::OwnCap(cap_kib)) => Some(cap_kib),
            _ => None,
        })
        .expect("the shared caches give the sccache cache its own cap")
}

/// The last five lines of the file at <path> that hold text, read from its
/// last 16 KiB, or what kept builds from reading it.
pub(crate) fn last_lines(path: &Path) -> String {
    match crate::text::file_end(path, 16 * 1024) {
        Ok((text, _)) => {
            let lines: Vec<&str> = text
                .lines()
                .filter(|line| !line.trim().is_empty())
                .collect();
            if lines.is_empty() {
                return "nothing".to_string();
            }
            lines[lines.len().saturating_sub(5)..].join(" | ")
        }
        Err(error) => format!("nothing builds could read ({error})"),
    }
}

/// Why <manager>'s job does not serve sccache's port, from what the manager
/// says about the job, the pid listening on the port, and the end of the
/// server's log. `confirm_serving` calls `not_serving` only once
/// `job_serves` said no, so a pid listening on the port is never the job's.
fn not_serving(
    manager: Manager,
    job: Option<&Job>,
    listener: Option<u32>,
    log: &str,
    log_end: &str,
) -> String {
    let said = match job {
        Some(job) => format!("{} says {}", manager.word(), job.text()),
        None => format!("{} has not loaded the job", manager.word()),
    };
    let port = match listener {
        None => format!("no process listens on port {}", crate::sccache::PORT),
        Some(pid) => format!(
            "pid {pid}, which {} does not run, listens on port {}",
            manager.word(),
            crate::sccache::PORT
        ),
    };
    format!("{said}; {port}; {log} ends with: {log_end}")
}

/// Waits until <manager>'s job serves sccache's port, asking <look> for the
/// job and the listening pid, and returns the job's pid. Fails after <limit>
/// with what the manager says, which process holds the port, and the end of
/// the server's log at <log>.
fn confirm_serving(
    manager: Manager,
    mut look: impl FnMut() -> Result<(Option<Job>, Option<u32>)>,
    limit: Duration,
    log: &Path,
    shown_log: &str,
) -> Result<u32> {
    let start = Instant::now();
    loop {
        let (job, listener) = look()?;
        if job_serves(job.as_ref(), listener) {
            return Ok(listener.expect("a serving job listens"));
        }
        if start.elapsed() >= limit {
            fail!(
                "{}'s sccache server does not serve sccache's port {} seconds after builds started it: {}",
                manager.word(),
                limit.as_secs(),
                not_serving(manager, job.as_ref(), listener, shown_log, &last_lines(log))
            );
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

/// How long builds waits for the compiles of a server it is about to stop.
const COMPILES_LIMIT: Duration = Duration::from_secs(10 * 60);

/// How long the manager's server may take to listen after builds starts it.
const START_LIMIT: Duration = Duration::from_secs(10);

/// Writes the sccache config with builds' cap and runs the sccache server
/// under this machine's service manager (service_manager.rs) for user <uid>,
/// whose home is <home>. `builds install` calls this on this Mac, and `builds
/// host setup` on each host. When the settings are unchanged and the
/// manager's server is the one listening on sccache's port, with the cap the
/// config holds, the function changes nothing. Otherwise it waits for the
/// compiles of the listening server to finish, stops that server, whether the
/// manager runs it or a client started it, starts the manager's, and checks
/// that the manager's server is the one listening. It fails, with what the
/// manager and the server's log say, when it is not.
pub fn run_sccache_server(
    places: &Places,
    system: &crate::system::System,
    shared: Option<&crate::shared_cache::Role>,
) -> Result<()> {
    run_main_sccache_server(places, system, shared)?;
    crate::sccache_local::install(places, system, shared)
}

/// `run_sccache_server` for the main server, on sccache's default port.
fn run_main_sccache_server(
    places: &Places,
    system: &crate::system::System,
    shared: Option<&crate::shared_cache::Role>,
) -> Result<()> {
    let (home, uid) = (places.home.as_path(), places.uid);
    let manager = Manager::here();
    let sccache_cap = sccache_cap_kib();
    let Some(sccache) = on_path("sccache") else {
        fail!("sccache is not installed")
    };
    let config = sccache_config_path(home);
    let job_path = crate::service_manager::job_path(home);
    for file in [&config, &job_path] {
        let dir = file.parent().expect("the file has a folder");
        std::fs::create_dir_all(dir).context(|| format!("creating {}", dir.display()))?;
    }
    let mut changed = false;
    if let Some(role) = shared.filter(|role| role.serves) {
        crate::shared_cache::serve(places, system, role.address)?;
    }
    if write_if_changed(&config, &sccache_config(sccache_cap))? {
        note(format!(
            "wrote {} ({} cache)",
            config.display(),
            human(sccache_cap)
        ));
        changed = true;
    }
    if write_if_changed(
        &job_path,
        &manager.job_text(
            &sccache,
            home,
            &places.sccache_tmp(),
            shared.map(|role| role.endpoint()).as_deref(),
        ),
    )? {
        note(format!("wrote {}", job_path.display()));
        changed = true;
    }
    let job = manager.read_job(system, uid)?;
    let listener = crate::sccache::listener(system)?;
    let serving = job_serves(job.as_ref(), listener);
    // A server reads its config when it starts, so one that started before
    // the config held this cap still runs with the old one.
    let running_cap = if serving {
        Some(crate::sccache::running_max_cache_size()?)
    } else {
        None
    };
    let cap_bytes = sccache_cap * 1024;
    if !changed && serving && running_cap == Some(cap_bytes) {
        note(format!(
            "the sccache server already runs under {} with these settings",
            manager.word()
        ));
        return Ok(());
    }
    if let Some(running) = running_cap.filter(|running| *running != cap_bytes) {
        note(format!(
            "the sccache server runs with a cap of {}, not the config's {}, so builds starts it again",
            crate::text::human_bytes(running),
            human(sccache_cap)
        ));
    }
    if let Some(pid) = listener {
        crate::sccache::wait_for_compiles(system, pid, COMPILES_LIMIT)?;
    }
    if job.is_some() {
        manager.stop(system, uid)?;
    }
    // A server that a client started holds sccache's port, and the
    // manager's server could not listen there.
    if crate::sccache::listening(system)? {
        crate::sccache::stop(system, &sccache)?;
    }
    manager.start(system, uid, &job_path)?;
    let log = home.join(manager.log_file());
    let pid = confirm_serving(
        manager,
        || {
            Ok((
                manager.read_job(system, uid)?,
                crate::sccache::listener(system)?,
            ))
        },
        START_LIMIT,
        &log,
        &tilde(&log, home),
    )?;
    note(format!(
        "started the sccache server under {} (pid {pid}, {})",
        manager.word(),
        job_path.display()
    ));
    Ok(())
}

/// Moves a host's stored state to this program's format
/// (`install_gate::FORMAT`), as install does on this Mac: takes the install
/// lock, closes the gates and waits for every use of the state that the
/// earlier program holds, then stamps the format. A host runs no app build,
/// so the install waits for none there. A host keeps no store and none
/// of the records that a format change has moved, so nothing else moves with
/// the stamp. <say> gets each line for the person.
pub fn move_host_state(places: &crate::places::Places, say: &mut dyn FnMut(String)) -> Result<()> {
    std::fs::create_dir_all(places.install_dir())
        .context(|| format!("creating {}", places.install_dir().display()))?;
    let installing = crate::install_gate::begin(places, say)?;
    if crate::install_gate::has_this_format(places)? {
        return Ok(());
    }
    let ended = crate::install_gate::wait_for_app_builds(
        places,
        &crate::install_gate::wake_app_build,
        say,
    )?;
    let closed = installing.close(ended, true, say)?;
    crate::install_gate::stamp_this_format(places)?;
    drop(closed);
    Ok(())
}

/// Moves this Mac's stored state to format 18 (install_gate.rs `FORMAT`):
/// deletes the Gradle lock files (`.app-gradle` at the volume's root), which
/// no build reads since the ledger alone records who holds a host's Gradle
/// daemons, and the room ledgers and room locks of the step store and the
/// hit store (store_room.rs), which have no cap now.
fn move_to_format_18(places: &crate::places::Places) -> Result<()> {
    let mut paths = vec![places.root.join(".app-gradle")];
    for store in [
        crate::step_store::root(places),
        crate::rustc_wrapper::compile_hits::root(places),
    ] {
        paths.push(store.join(crate::store_room::LEDGER));
        paths.push(store.join(crate::store_room::LOCK));
    }
    for path in paths {
        crate::units::remove(&path)?;
    }
    Ok(())
}

/// Moves this Mac's stored state to format 16 (install_gate.rs `FORMAT`),
/// where each app's build runs in a worktree: takes the app checkout counts
/// out of the live rule's file (reservations.rs `drop_checkout_words`) and
/// deletes, in each repo's folder on the build volume, the files the app
/// checkouts' lanes kept: each lane's set of app checkouts, their removal
/// and owner records, locks and queue (`lane_file`). It also deletes every
/// record of a run the dashboard started (the `.json` and `.log` files in
/// the daemon's runs folder): the dashboard starts only shots runs now, and
/// their record names its commit `commit` (daemon/runs.rs). The worktrees of
/// the app checkouts stay until the person removes them.
fn move_to_format_16(places: &crate::places::Places) -> Result<()> {
    crate::reservations::drop_checkout_words(places)?;
    let runs = places.daemon_dir().join("runs");
    match std::fs::read_dir(&runs) {
        Ok(entries) => {
            for entry in entries {
                let path = entry
                    .context(|| format!("reading {}", runs.display()))?
                    .path();
                let name = crate::checkout::file_name(&path);
                if name.ends_with(".json") || name.ends_with(".log") {
                    std::fs::remove_file(&path)
                        .context(|| format!("deleting {}", path.display()))?;
                }
            }
        }
        Err(error) if crate::fail::gone(&error) => {}
        Err(error) => crate::fail!("reading {}: {error}", runs.display()),
    }
    let repos = match std::fs::read_dir(&places.root) {
        Ok(read) => read,
        Err(error) if crate::fail::gone(&error) => return Ok(()),
        Err(error) => crate::fail!("reading {}: {error}", places.root.display()),
    };
    for repo in repos {
        let repo = repo.context(|| format!("reading {}", places.root.display()))?;
        // macOS's own folders at the volume's root hold no repo, and most
        // are closed to the user.
        let macos = repo
            .file_name()
            .to_str()
            .is_some_and(|name| crate::places::MACOS_ENTRIES.contains(&name));
        if macos || !repo.file_type().is_ok_and(|kind| kind.is_dir()) {
            continue;
        }
        let entries = std::fs::read_dir(repo.path())
            .context(|| format!("reading {}", repo.path().display()))?;
        for entry in entries {
            let entry = entry.context(|| format!("reading {}", repo.path().display()))?;
            if !entry.file_name().to_str().is_some_and(lane_file) {
                continue;
            }
            let path = entry.path();
            let removed = if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                std::fs::remove_dir_all(&path)
            } else {
                std::fs::remove_file(&path)
            };
            removed.context(|| format!("deleting {}", path.display()))?;
        }
    }
    Ok(())
}

/// Is <name> one of the files an app checkouts' lane kept in its repo's
/// folder before format 16: `app-<lane>-checkouts`, `-checkouts-removed`,
/// `-owners`, `.locks` or `.queue`?
fn lane_file(name: &str) -> bool {
    let Some(rest) = name.strip_prefix("app-") else {
        return false;
    };
    [
        "-checkouts",
        "-checkouts-removed",
        "-owners",
        ".locks",
        ".queue",
    ]
    .iter()
    .any(|end| {
        rest.strip_suffix(end)
            .is_some_and(|lane| !lane.is_empty() && !lane.contains(['.', '/']))
    })
}

/// How `replace_program` ended.
enum Replaced {
    /// It put this program on PATH.
    Put,
    /// A store has another schema than this program's, or the state another
    /// format, and no waiter has waited for the app builds yet
    /// (install_pending.rs): the caller records this install as pending
    /// while it holds the install lock.
    Pending(Box<crate::install_gate::Installing>),
    /// A waiter found that the pending install is not this program's: it
    /// was cleared, or names another version, whose waiter runs it.
    NotPending,
}

/// Moves the stores to this program's schema and the stored state to its
/// format (`install_gate::FORMAT`), and puts this program on PATH with <put>,
/// which also restarts the dashboards. A program whose schema only adds to
/// the stores' moves them at once and waits for no command. A program that
/// changes a store in another way, or the state, moves them only with
/// <app_builds>, the closed app builds gate that a waiter of a pending install
/// holds once no app build of the earlier builds is left (install_pending.rs),
/// since an app build reads the stores and the state from its start to its
/// end; without it, the install is pending. An install that <replaces_pool>,
/// since a pool of other code runs (token_pool_service.rs), is pending too: an
/// app build of the earlier builds joins the pool for each of its steps, so
/// the pool is replaced only once none is left. Its waiter then waits for the
/// pool's other jobs before it puts its program on PATH
/// (token_pool_service.rs `Replacing`). A waiter's install runs only
/// while the pending install is this program's. Every install that puts its
/// program on PATH clears the pending install. Gives <say> each line it has
/// for the person.
fn replace_program(
    places: &crate::places::Places,
    (put, app_builds): (
        impl FnOnce() -> Result<()>,
        Option<crate::install_gate::AppBuildsEnded>,
    ),
    replaces_pool: bool,
    say: &mut dyn FnMut(String),
) -> Result<Replaced> {
    let installing = crate::install_gate::begin(places, say)?;
    if app_builds.is_some()
        && crate::install_pending::pending(places)?.as_deref() != Some(env!("BUILDS_SOURCE"))
    {
        return Ok(Replaced::NotPending);
    }
    let keeps_format = crate::install_gate::has_this_format(places)?;
    let moves = crate::migrate::stores_move(places)?;
    if moves != crate::migrate::StoresMove::Changes
        && keeps_format
        && !(replaces_pool && app_builds.is_none())
    {
        if moves == crate::migrate::StoresMove::Adds {
            // This program's schema only adds to each store's, so the
            // earlier builds reads and writes a moved store as it did (db.rs
            // `require_stamp`): no command, app build included, waits, and
            // each one goes on with the earlier builds. SQLite makes each
            // store's move one transaction. A store that an earlier command
            // makes after the move has the earlier schema, and this program
            // moves it when it opens it (db.rs `stamp_after_move`).
            say(
                "this builds' schema only adds to the stores' schemas and the stored state has its format, so install moves the stores now and waits for no builds command"
                    .to_string(),
            );
            crate::migrate::migrate_stores(places)?;
        } else {
            // A command that runs the installed program writes the schema
            // this program reads, so install waits for none.
            say(
                "every store has this builds' schema and the stored state has its format, so install waits for no builds command"
                    .to_string(),
            );
        }
        put()?;
        crate::install_pending::clear(places)?;
        installing.remove_ended_uses()?;
        drop(installing);
        return Ok(Replaced::Put);
    }
    let Some(app_builds) = app_builds else {
        return Ok(Replaced::Pending(Box::new(installing)));
    };
    // No builds command uses the stores from closing the gates until the new
    // program is on PATH, so none writes a store of another schema. Install
    // waits for each job that reads the state only when it changes the
    // format (install_gate.rs `Installing::close`); its waiter waited for the
    // app builds before. The waiter runs apart from every builds command, so
    // none of them waits for it.
    let closed = installing.close(app_builds, !keeps_format, say)?;
    crate::migrate::migrate_stores(places)?;
    // Format 17 moves nothing: the app builds that wrote the earlier records
    // have ended.
    let format = crate::install_gate::format_of(places)?;
    if format < 16 {
        move_to_format_16(places)?;
    }
    if format < 18 {
        move_to_format_18(places)?;
    }
    crate::install_gate::stamp_this_format(places)?;
    put()?;
    crate::install_pending::clear(places)?;
    drop(closed);
    Ok(Replaced::Put)
}

/// `builds install [--after-app-builds]`. An install of a program that
/// moves a store or the stored state is pending until no app build of the
/// earlier builds is left: it records itself, starts its waiter and returns
/// (install_pending.rs). The waiter is this command with <after_app_builds>:
/// it waits for the app builds, then installs, and records how it failed
/// when it fails, since no caller waits for it.
pub fn cmd_install(tool: &Tool, after_app_builds: bool) -> Result<()> {
    let places = &tool.places;
    if !after_app_builds {
        let replaced = replace(tool, None, &Cell::new(false))?;
        return finish(tool, replaced, None);
    }
    let _folder = crate::install_pending::adopt_folder_hold()?;
    let _waiter = crate::install_pending::take_waiter(places)?;
    let on_path = Cell::new(false);
    let installed = crate::install_gate::wait_for_app_builds(
        places,
        &crate::install_gate::wake_app_build,
        &mut |line| note(line),
    )
    .and_then(|ended| {
        // A job of the old pool compiles through the program on PATH, so the
        // old pool's jobs end before this program goes there.
        let replacing = crate::token_pool_service::Replacing::begin(places, &|line| note(line))?;
        Ok((replace(tool, Some(ended), &on_path)?, replacing))
    })
    .and_then(|(replaced, replacing)| finish(tool, replaced, replacing));
    let Err(error) = installed else {
        return Ok(());
    };
    let why = error.to_string();
    let failure = if on_path.get() {
        crate::install_pending::Failure::AfterPath(why)
    } else {
        crate::install_pending::Failure::EarlierOnPath(why)
    };
    let recorded = crate::install_pending::record_failure(places, &failure);
    crate::fail::with_cleanup(Err(error), recorded)
}

/// Puts this program on PATH, setting <on_path> once it is there
/// (`put_on_path`), or finds it pending when it moves a store or the state
/// with no <app_builds> (`replace_program`).
fn replace(
    tool: &Tool,
    app_builds: Option<crate::install_gate::AppBuildsEnded>,
    on_path: &Cell<bool>,
) -> Result<Replaced> {
    let places = &tool.places;
    replace_program(
        places,
        (|| put_on_path(places, &tool.program, on_path), app_builds),
        crate::token_pool_service::replaces_running_pool(places)?,
        &mut |line| note(line),
    )
}

/// The rest of the install once `replace` returned <replaced>: what an
/// install does with its program on PATH, or the record and the waiter of
/// a pending install.
fn finish(
    tool: &Tool,
    replaced: Replaced,
    replacing: Option<crate::token_pool_service::Replacing>,
) -> Result<()> {
    let places = &tool.places;
    match replaced {
        Replaced::Put => install_the_rest(tool, replacing)?,
        Replaced::Pending(installing) => {
            let folder = match crate::programs::pin_this(&places.home)? {
                crate::programs::Pin::Pinned(pinned) => pinned,
                crate::programs::Pin::Replaced(why) => fail!("{why}"),
            };
            let version = folder.version().to_string();
            crate::install_pending::record(places, &version)?;
            drop(installing);
            let (hold, _) = folder.for_exec(None)?;
            crate::install_pending::start_waiter(places, &version, hold)?;
        }
        Replaced::NotPending => note(
            "the pending builds install is not this version's: a later install's waiter runs it, or an install that moved nothing put its program on PATH meanwhile",
        ),
    }
    Ok(())
}

/// What `builds install` does once its program is on PATH: the caches, the
/// cargo programs, the sccache server, the cleanup service, the NativeLink
/// service's server and worker (nativelink_service.rs), the token pool,
/// Xcode's DerivedData, and the same builds on every host.
fn install_the_rest(
    tool: &Tool,
    replacing: Option<crate::token_pool_service::Replacing>,
) -> Result<()> {
    let home = &tool.places.home;
    tool.places.require_volume()?;
    let caches = tool.places.caches();
    let derived_data = tool.places.derived_data();
    for dir in [&caches, &derived_data] {
        std::fs::create_dir_all(dir).context(|| format!("creating {}", dir.display()))?;
    }
    for cache in SHARED_CACHES {
        match cache.link_path(home) {
            Some(link) => link_cache(&caches.join(cache.name), &link, home)?,
            None => {
                let dir = caches.join(cache.name);
                std::fs::create_dir_all(&dir).context(|| format!("creating {}", dir.display()))?;
            }
        }
    }
    crate::cargo_program::install_all(home)?;
    crate::gradle_tokens::install(home)?;
    run_sccache_server(
        &tool.places,
        &tool.system,
        this_mac_role(&tool.places)?.as_ref(),
    )?;
    crate::cleanup_service::install(&tool.places, &tool.system)?;
    crate::nativelink_service::install(
        &tool.places,
        &tool.system,
        &crate::nativelink_service::Here::this_mac(&tool.places, &tool.system)?,
    )?;
    crate::token_pool_service::install(&tool.places, &tool.system, replacing)?;
    crate::programs::remove_others(home, &[])?;
    // xcodebuild runs without -derivedDataPath, and the Xcode app, write
    // here.
    let current = tool
        .system
        .command(Program::Defaults)?
        .args(["read", "com.apple.dt.Xcode", "IDECustomDerivedDataLocation"])
        .stderr(Stdio::null())
        .output()
        .context(|| "running defaults".to_string())?;
    let current = String::from_utf8_lossy(&current.stdout).trim().to_string();
    if current != derived_data.to_string_lossy() {
        let status = tool
            .system
            .command(Program::Defaults)?
            .args([
                "write",
                "com.apple.dt.Xcode",
                "IDECustomDerivedDataLocation",
                "-string",
            ])
            .arg(&derived_data)
            .status()
            .context(|| "running defaults".to_string())?;
        if !status.success() {
            fail!("defaults write com.apple.dt.Xcode IDECustomDerivedDataLocation failed");
        }
        note(format!(
            "pointed Xcode's default DerivedData at {} (was {}); a running Xcode uses it once relaunched",
            derived_data.display(),
            if current.is_empty() {
                "~/Library/Developer/Xcode/DerivedData".to_string()
            } else {
                current
            }
        ));
    }
    install_on_hosts(&tool.places, &tool.ssh(), &tool.program)
}

/// This Mac's role in the shared compile cache (shared_cache.rs).
fn this_mac_role(places: &Places) -> Result<Option<crate::shared_cache::Role>> {
    let record = crate::shared_cache::read(places)?;
    Ok(crate::shared_cache::Role::of(
        record.as_ref(),
        crate::host::LOCAL,
        crate::host_platform::Os::here(),
    ))
}

/// Gives this Mac's sccache server and each host's the roles that the
/// shared cache's record names, as `builds install` does: runs this Mac's
/// server and puts this builds on every host, which runs theirs.
pub fn set_up_sccache(tool: &Tool) -> Result<()> {
    run_sccache_server(
        &tool.places,
        &tool.system,
        this_mac_role(&tool.places)?.as_ref(),
    )?;
    install_on_hosts(&tool.places, &tool.ssh(), &tool.program)
}

/// Installs <builds>, this build, on every recorded host
/// (`host_setup::install_on_host`): copies it there, so each host's jobs run
/// the builds this Mac runs, and has it write the host's sccache config with
/// builds' cap and run its sccache server under its service manager, so a
/// change of the
/// cap reaches every host when it lands. The function tries every host
/// first, then fails and names each host it could not install on. `builds
/// health` reports a host that runs a different builds, or whose sccache
/// config does not hold builds' cap, until a later install or `builds host
/// setup` fixes it.
fn install_on_hosts(
    places: &crate::places::Places,
    ssh: &crate::host::Ssh,
    builds: &Path,
) -> Result<()> {
    let hosts = crate::host::read_remote(places)?;
    let installed = crate::checkout::parallel_map(&hosts, |host| {
        let target = host
            .target
            .as_deref()
            .expect("a recorded host has a target");
        let os = crate::host::read_probe(ssh, Some(target))
            .map_err(crate::fail::Fail::Message)?
            .platform
            .os;
        crate::host_setup::install_on_host(places, ssh, host, os, builds)
    });
    let mut failed = Vec::new();
    for (host, result) in hosts.iter().zip(installed) {
        match result {
            Ok((_, said)) => note(format!(
                "installed this builds on host {}: {}",
                host.name,
                said.trim()
            )),
            Err(error) => failed.push(format!("host {}: {}", host.name, error.text())),
        }
    }
    if !failed.is_empty() {
        fail!(
            "builds install updated builds on this Mac but could not install it on these hosts: {}. `builds host setup <name>` installs it there",
            failed.join("; ")
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::sccache::parse_job;
    use crate::sccache::tests::{RESPAWNING, RUNNING};

    #[test]
    fn a_comment_is_no_setting() {
        let old = "# Written by builds install (/Users/x/dev/agent-instructions/scripts/builds/builds).\n[cache.disk]\nsize = 32212254720\n";
        assert_eq!(settings(old), settings(&sccache_config(30 * 1024 * 1024)));
        assert_ne!(settings(old), settings(&sccache_config(20 * 1024 * 1024)));
    }

    #[test]
    fn installing_from_the_installed_binary_fails_loudly() {
        let dir = std::env::temp_dir().join(format!("builds-install-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let installed = dir.join("builds");
        std::fs::write(&installed, "x").unwrap();
        let other = dir.join("fresh");
        std::fs::write(&other, "y").unwrap();
        let link = dir.join("link");
        std::os::unix::fs::symlink(&installed, &link).unwrap();
        let refusal = |me: &Path| match require_new_build(me, &installed) {
            Err(crate::fail::Fail::Message(message)) => message,
            other => panic!("expected a refusal, got {other:?}"),
        };
        assert!(refusal(&installed).contains("scripts/builds"));
        assert!(
            refusal(&link).contains("install"),
            "a link to the installed binary is the installed binary"
        );
        require_new_build(&other, &installed).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Setup confirms launchd's server once it listens, and when it never
    /// does, fails with what launchd says, which process holds the port, and
    /// the end of the server's log.
    #[test]
    fn confirming_launchds_server_waits_for_it_and_fails_with_what_launchd_and_the_log_say() {
        let scratch = crate::testing::Scratch::new("install-confirm");
        let log = scratch.dir.join("sccache-server.log");
        let mut looks = vec![
            (Some(parse_job(RUNNING).unwrap()), Some(2914)),
            (Some(parse_job(RUNNING).unwrap()), None),
            (None, None),
        ];
        let launchd = Manager::sccache(crate::host_platform::Os::Mac);
        let pid = confirm_serving(
            launchd,
            || Ok(looks.pop().unwrap()),
            Duration::from_secs(10),
            &log,
            "the log",
        )
        .unwrap();
        assert_eq!(pid, 2914);

        let mut said = String::new();
        for line in 0..20 {
            said.push_str(&format!("line {line}\n"));
        }
        said.push_str("sccache: error: Address already in use (os error 48)\n\n");
        std::fs::write(&log, said).unwrap();
        let Err(crate::fail::Fail::Message(message)) = confirm_serving(
            launchd,
            || Ok((Some(parse_job(RESPAWNING).unwrap()), Some(77))),
            Duration::from_millis(300),
            &log,
            "the log",
        ) else {
            panic!("expected a failure");
        };
        assert!(
            message.contains("launchd says state = spawn scheduled, last exit code = 2"),
            "{message}"
        );
        assert!(
            message.contains("pid 77, which launchd does not run, listens on port 4226"),
            "{message}"
        );
        assert!(
            message.ends_with(
                "the log ends with: line 16 | line 17 | line 18 | line 19 | sccache: error: Address already in use (os error 48)"
            ),
            "{message}"
        );
        assert!(
            not_serving(launchd, None, None, "the log", "nothing")
                .starts_with("launchd has not loaded the job; no process listens on port 4226")
        );
        assert!(
            last_lines(&scratch.dir.join("missing.log")).starts_with("nothing builds could read")
        );
    }

    /// What a thread that runs `replace_program` tells the test.
    #[derive(Debug, PartialEq)]
    enum Event {
        /// A line `replace_program` gave its `say`.
        Said(String),
        /// `replace_program` called its `put`.
        Put,
        /// `replace_program` returned, with how it ended: `put`, `pending`
        /// or `not pending`.
        Done(&'static str),
    }

    /// How long a test waits for an event that must come before it fails:
    /// the event, not this time, tells the test that something happened.
    const PATIENCE: Duration = Duration::from_secs(30);

    /// Runs `replace_program` on a thread with no holder, and sends what it
    /// says, when it puts the program on PATH and when it returns. With
    /// <after_app_builds>, the thread is a waiter of a pending install: it
    /// waits for the app builds first (`install_gate::wait_for_app_builds`).
    fn installing_as(
        places: &crate::places::Places,
        (after_app_builds, replaces_pool): (bool, bool),
    ) -> (
        std::thread::JoinHandle<()>,
        std::sync::mpsc::Receiver<Event>,
    ) {
        let (events, received) = std::sync::mpsc::channel();
        let places = places.clone();
        let install = std::thread::spawn(move || {
            let put = events.clone();
            let say = &mut |line| events.send(Event::Said(line)).unwrap();
            let app_builds = after_app_builds
                .then(|| crate::install_gate::wait_for_app_builds(&places, &|_| (), say).unwrap());
            let replaced = replace_program(
                &places,
                (
                    move || {
                        put.send(Event::Put).unwrap();
                        Ok(())
                    },
                    app_builds,
                ),
                replaces_pool,
                say,
            )
            .unwrap();
            events
                .send(Event::Done(match replaced {
                    Replaced::Put => "put",
                    Replaced::Pending(_) => "pending",
                    Replaced::NotPending => "not pending",
                }))
                .unwrap();
        });
        (install, received)
    }

    /// `installing_as` for an install that no waiter runs, and whose program
    /// leaves the running token pool alone.
    fn installing(
        places: &crate::places::Places,
    ) -> (
        std::thread::JoinHandle<()>,
        std::sync::mpsc::Receiver<Event>,
    ) {
        installing_as(places, (false, false))
    }

    fn next(events: &std::sync::mpsc::Receiver<Event>) -> Event {
        events.recv_timeout(PATIENCE).expect("the event comes")
    }

    /// A hook run's use of the stores, held for its life, for process <pid>.
    fn hook_run(places: &crate::places::Places, pid: u32) -> crate::install_gate::Use {
        match crate::install_gate::enter_for_life(
            places,
            pid,
            "checks run",
            "10:00:00",
            &mut |line| panic!("the gate is open: {line}"),
        )
        .unwrap()
        {
            crate::install_gate::Entered::Start(held) => held,
            crate::install_gate::Entered::RunAgain => panic!("the gate is open"),
        }
    }

    /// When every store already has this program's schema, install moves no
    /// store, so it puts the program on PATH while a hook run holds its use,
    /// and leaves the gate open for the next hook run.
    #[test]
    fn an_install_that_changes_no_schema_waits_for_no_command() {
        let scratch = crate::testing::Scratch::new("install-same-schema");
        let places = scratch.places();
        let store = places.lists.join("builds");
        std::fs::create_dir_all(&store).unwrap();
        drop(crate::db::open(&store.join(crate::db::DATABASE), crate::db::Make::Allowed).unwrap());
        std::fs::create_dir_all(places.install_dir()).unwrap();
        crate::install_gate::stamp_this_format(&places).unwrap();
        let held = hook_run(&places, 11);
        let uses = places.install_dir().join("commands");
        std::fs::write(
            uses.join("99"),
            "process 99, builds checks run, since 09:00:00\n",
        )
        .unwrap();
        let (install, events) = installing(&places);
        assert_eq!(
            next(&events),
            Event::Said(
                "every store has this builds' schema and the stored state has its format, so install waits for no builds command"
                    .to_string()
            )
        );
        assert_eq!(next(&events), Event::Put);
        assert_eq!(next(&events), Event::Done("put"));
        install.join().unwrap();
        assert!(
            !uses.join("99").exists(),
            "install removes the file of a use whose process died"
        );
        assert!(uses.join("11").exists(), "the hook run still holds its use");
        drop(hook_run(&places, 12));
        drop(held);
    }

    /// When a store has an older schema, the install is pending, and its
    /// waiter waits for the hook run's use before it moves the store and puts
    /// the program on PATH.
    #[test]
    fn an_install_that_changes_a_schema_waits_for_the_commands_that_use_the_stores() {
        let scratch = crate::testing::Scratch::new("install-older-schema");
        let places = scratch.places();
        let store =
            crate::migrate::tests::store_before_kept_open_finding(&places.lists.join("bae"));
        std::fs::create_dir_all(places.install_dir()).unwrap();
        crate::install_gate::stamp_this_format(&places).unwrap();
        let held = hook_run(&places, 11);
        crate::install_pending::record(&places, env!("BUILDS_SOURCE")).unwrap();
        let (install, events) = installing_as(&places, (true, false));
        assert_eq!(
            next(&events),
            Event::Said("waiting for process 11, builds checks run, since 10:00:00".to_string())
        );
        drop(held);
        assert_eq!(next(&events), Event::Put);
        assert_eq!(next(&events), Event::Done("put"));
        install.join().unwrap();
        assert!(
            crate::db::open_reader(&store).unwrap().is_some(),
            "the store has today's schema"
        );
    }

    /// An app build's use, held for its life, for process <pid>.
    fn app_build(places: &crate::places::Places, pid: u32) -> crate::install_gate::Use {
        match crate::install_gate::enter_app_build(places, pid, "app-build demo", "10:00:00")
            .unwrap()
        {
            crate::install_gate::Entered::Start(crate::install_gate::StateEntry::Use(held)) => held,
            _ => panic!("the app builds gate is open and no process covers this one"),
        }
    }

    /// A scratch home whose stores have this program's schema.
    fn places_with_current_stores(name: &str) -> (crate::testing::Scratch, crate::places::Places) {
        let scratch = crate::testing::Scratch::new(name);
        let places = scratch.places();
        let store = places.lists.join("builds");
        std::fs::create_dir_all(&store).unwrap();
        drop(crate::db::open(&store.join(crate::db::DATABASE), crate::db::Make::Allowed).unwrap());
        std::fs::create_dir_all(places.install_dir()).unwrap();
        crate::install_gate::stamp_this_format(&places).unwrap();
        (scratch, places)
    }

    /// The move to format 16 deletes each repo folder's lane files and
    /// keeps its other files, deletes every run record of the dashboard, and
    /// passes over macOS's own folders at the volume's root, which the user
    /// cannot read.
    #[test]
    fn the_move_to_format_16_deletes_the_lane_files_and_reads_no_macos_folder() {
        use std::os::unix::fs::PermissionsExt;
        let scratch = crate::testing::Scratch::new("install-format-16");
        let places = scratch.places();
        let repo = places.root.join("demo");
        std::fs::create_dir_all(repo.join("app-mac.locks")).unwrap();
        for file in ["app-mac-checkouts", "app-ios.queue", "side-1.json"] {
            std::fs::write(repo.join(file), "").unwrap();
        }
        let runs = places.daemon_dir().join("runs");
        std::fs::create_dir_all(&runs).unwrap();
        for file in [
            "demo.mac.json",
            "demo.shots.mac.a.json",
            "demo.shots.mac.a.log",
        ] {
            std::fs::write(runs.join(file), "").unwrap();
        }
        let closed = places.root.join(".Spotlight-V100");
        std::fs::create_dir_all(&closed).unwrap();
        std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o000)).unwrap();
        let moved = move_to_format_16(&places);
        std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o755)).unwrap();
        moved.unwrap();
        let mut left: Vec<String> = std::fs::read_dir(&repo)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        left.sort();
        assert_eq!(left, ["side-1.json"]);
        assert_eq!(std::fs::read_dir(&runs).unwrap().count(), 0);
    }

    /// The move to format 18 deletes the Gradle lock files and the room
    /// files of the stores that have no cap, and finds nothing to do when
    /// they are gone.
    #[test]
    fn the_move_to_format_18_deletes_the_gradle_locks_and_the_stores_room_files() {
        let scratch = crate::testing::Scratch::new("install-format-18");
        let places = scratch.places();
        let locks = places.root.join(".app-gradle");
        std::fs::create_dir_all(&locks).unwrap();
        std::fs::write(locks.join("local"), "").unwrap();
        let steps = crate::step_store::root(&places);
        let hits = crate::rustc_wrapper::compile_hits::root(&places);
        for store in [&steps, &hits] {
            std::fs::create_dir_all(store).unwrap();
            std::fs::write(store.join(".room"), "12\n").unwrap();
            std::fs::write(store.join(".room.lock"), "").unwrap();
        }
        std::fs::create_dir_all(steps.join("bridge")).unwrap();
        move_to_format_18(&places).unwrap();
        assert!(!locks.exists());
        for store in [&steps, &hits] {
            assert!(!store.join(".room").exists() && !store.join(".room.lock").exists());
        }
        assert!(
            steps.join("bridge").is_dir(),
            "the move deleted a stored step"
        );
        move_to_format_18(&places).unwrap();
    }

    /// When the stored state has another format, an install moves nothing,
    /// puts nothing on PATH and waits for nothing: it is pending, while an
    /// app build runs on the earlier builds.
    #[test]
    fn an_install_that_changes_the_format_is_pending_and_waits_for_nothing() {
        let (_scratch, places) = places_with_current_stores("install-format-pending");
        let held = app_build(&places, 21);
        std::fs::write(places.install_dir().join("format"), "0\n").unwrap();
        let (install, events) = installing(&places);
        assert_eq!(next(&events), Event::Done("pending"));
        install.join().unwrap();
        assert!(!crate::install_gate::has_this_format(&places).unwrap());
        assert!(places.install_dir().join("lanes/21").exists());
        drop(held);
    }

    /// The waiter of a pending install waits for every app build of the
    /// earlier builds, then moves the state to its format, puts its program
    /// on PATH and clears the record.
    #[test]
    fn a_pending_install_moves_the_state_once_no_app_build_is_left() {
        let (_scratch, places) = places_with_current_stores("install-format-waiter");
        let held = app_build(&places, 21);
        std::fs::write(places.install_dir().join("format"), "0\n").unwrap();
        crate::install_pending::record(&places, env!("BUILDS_SOURCE")).unwrap();
        let (install, events) = installing_as(&places, (true, false));
        assert_eq!(
            next(&events),
            Event::Said(
                "waiting for process 21, builds app-build demo, since 10:00:00".to_string()
            )
        );
        drop(held);
        assert_eq!(next(&events), Event::Put);
        assert_eq!(next(&events), Event::Done("put"));
        install.join().unwrap();
        assert!(crate::install_gate::has_this_format(&places).unwrap());
        assert_eq!(crate::install_pending::pending(&places).unwrap(), None);
    }

    /// An install whose program replaces the running token pool, with every
    /// store at its schema and the state at its format, puts nothing on PATH
    /// while an app build of the earlier builds runs, since that build joins
    /// the pool again for each of its steps: it is pending, and its waiter
    /// puts the program on PATH once no app build is left.
    #[test]
    fn an_install_that_replaces_the_token_pool_is_pending_while_an_app_build_runs() {
        let (_scratch, places) = places_with_current_stores("install-pool-pending");
        let held = app_build(&places, 21);
        let (install, events) = installing_as(&places, (false, true));
        assert_eq!(next(&events), Event::Done("pending"));
        install.join().unwrap();
        crate::install_pending::record(&places, env!("BUILDS_SOURCE")).unwrap();
        let (waiter, events) = installing_as(&places, (true, true));
        assert_eq!(
            next(&events),
            Event::Said(
                "waiting for process 21, builds app-build demo, since 10:00:00".to_string()
            )
        );
        drop(held);
        assert!(matches!(next(&events), Event::Said(_)));
        assert_eq!(next(&events), Event::Put);
        assert_eq!(next(&events), Event::Done("put"));
        waiter.join().unwrap();
        assert_eq!(crate::install_pending::pending(&places).unwrap(), None);
    }

    /// A waiter whose version the record does not name installs nothing: a
    /// later install's waiter runs that one.
    #[test]
    fn a_waiter_of_an_install_that_is_no_longer_pending_installs_nothing() {
        let (_scratch, places) = places_with_current_stores("install-format-superseded");
        std::fs::write(places.install_dir().join("format"), "0\n").unwrap();
        crate::install_pending::record(&places, "later").unwrap();
        let (install, events) = installing_as(&places, (true, false));
        assert_eq!(next(&events), Event::Done("not pending"));
        install.join().unwrap();
        assert!(!crate::install_gate::has_this_format(&places).unwrap());
        assert_eq!(
            crate::install_pending::pending(&places).unwrap().as_deref(),
            Some("later")
        );
    }

    /// A waiter's failure keeps whether it came before or after the waiter
    /// put its program on PATH, and an install that puts its program there
    /// clears it.
    #[test]
    fn a_waiters_failure_says_whether_its_builds_reached_path() {
        use crate::install_pending::{Failure, clear, failure, record_failure};
        let (_scratch, places) = places_with_current_stores("install-pending-failure");
        for recorded in [
            Failure::EarlierOnPath("the stores did not move\nat step 2".to_string()),
            Failure::AfterPath("host mini cannot take it".to_string()),
        ] {
            record_failure(&places, &recorded).unwrap();
            assert_eq!(failure(&places).unwrap(), Some(recorded));
        }
        clear(&places).unwrap();
        assert_eq!(failure(&places).unwrap(), None);
    }

    /// A record of a pending install that names no version is damaged, and
    /// reading it fails rather than finding no install pending.
    #[test]
    fn a_pending_install_record_that_names_no_version_fails() {
        let (_scratch, places) = places_with_current_stores("install-pending-empty");
        std::fs::write(places.install_dir().join("pending-install"), "\n").unwrap();
        let said = crate::install_pending::pending(&places).unwrap_err().text();
        assert!(said.ends_with("pending-install names no version"), "{said}");
    }

    /// When the stored state keeps its format, install waits for no running
    /// app build, which keeps its use, and clears a pending install, whose
    /// program it replaces on PATH.
    #[test]
    fn an_install_that_keeps_the_format_waits_for_no_app_build() {
        let (_scratch, places) = places_with_current_stores("install-format-kept");
        let held = app_build(&places, 21);
        crate::install_pending::record(&places, "earlier").unwrap();
        let (install, events) = installing(&places);
        assert_eq!(
            next(&events),
            Event::Said(
                "every store has this builds' schema and the stored state has its format, so install waits for no builds command"
                    .to_string()
            )
        );
        assert_eq!(next(&events), Event::Put);
        assert_eq!(next(&events), Event::Done("put"));
        install.join().unwrap();
        assert!(places.install_dir().join("lanes/21").exists());
        assert_eq!(crate::install_pending::pending(&places).unwrap(), None);
        drop(held);
    }

    /// A store that lacks only tables this program's schema adds moves at
    /// once: the install waits for no app build, which goes on with the
    /// earlier builds, and needs no waiter.
    #[test]
    fn an_install_that_only_adds_to_a_schema_moves_the_stores_and_waits_for_no_app_build() {
        let (_scratch, places) = places_with_current_stores("install-adds");
        let store = places.lists.join("bae");
        std::fs::create_dir_all(&store).unwrap();
        let path = store.join(crate::db::DATABASE);
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute_batch(&crate::db::schema_before_job_tokens())
            .unwrap();
        conn.pragma_update(
            None,
            "user_version",
            crate::migrate::BEFORE_JOB_TOKENS_STAMP,
        )
        .unwrap();
        drop(conn);
        let held = app_build(&places, 21);
        let (install, events) = installing(&places);
        assert_eq!(
            next(&events),
            Event::Said(
                "this builds' schema only adds to the stores' schemas and the stored state has its format, so install moves the stores now and waits for no builds command"
                    .to_string()
            )
        );
        assert_eq!(next(&events), Event::Put);
        assert_eq!(next(&events), Event::Done("put"));
        install.join().unwrap();
        assert_eq!(crate::db::stamp_at(&path).unwrap(), crate::db::stamp());
        assert!(places.install_dir().join("lanes/21").exists());
        drop(held);
    }

    /// A store that this program's schema changes by dropping what the
    /// earlier builds writes stays as it is while an app build runs: the
    /// install is pending.
    #[test]
    fn an_install_that_drops_from_a_schema_is_pending_while_an_app_build_runs() {
        let (_scratch, places) = places_with_current_stores("install-drops");
        let store =
            crate::migrate::tests::store_before_kept_open_finding(&places.lists.join("bae"));
        let held = app_build(&places, 21);
        let (install, events) = installing(&places);
        assert_eq!(next(&events), Event::Done("pending"));
        install.join().unwrap();
        assert_ne!(crate::db::stamp_at(&store).unwrap(), crate::db::stamp());
        drop(held);
    }

    /// With no store that has a schema, the stores do not say which schema
    /// the installed program writes, so the waiter of the install waits for
    /// the hook run's use.
    #[test]
    fn an_install_with_no_store_waits_for_the_commands_that_use_the_stores() {
        let scratch = crate::testing::Scratch::new("install-no-store");
        let places = scratch.places();
        std::fs::create_dir_all(places.lists.join("builds")).unwrap();
        std::fs::create_dir_all(places.install_dir()).unwrap();
        crate::install_gate::stamp_this_format(&places).unwrap();
        let held = hook_run(&places, 11);
        crate::install_pending::record(&places, env!("BUILDS_SOURCE")).unwrap();
        let (install, events) = installing_as(&places, (true, false));
        assert_eq!(
            next(&events),
            Event::Said("waiting for process 11, builds checks run, since 10:00:00".to_string())
        );
        drop(held);
        assert_eq!(next(&events), Event::Put);
        assert_eq!(next(&events), Event::Done("put"));
        install.join().unwrap();
    }

    /// Every host that answers gets this build and runs its `host
    /// setup-here`, which writes the host's sccache config, so a change of
    /// builds' cap reaches the host. The install fails with an error that
    /// names each host that does not answer.
    #[test]
    fn install_copies_this_build_to_every_host_sets_it_up_and_names_the_ones_it_missed() {
        use std::os::unix::fs::PermissionsExt;
        let scratch = crate::testing::Scratch::new("install-hosts");
        let places = scratch.places();
        let home = scratch.dir.join("remote-home");
        let ssh = crate::host::tests::fake_ssh(&scratch, &home);
        let hosts = crate::host::hosts_file(&places);
        std::fs::create_dir_all(hosts.parent().unwrap()).unwrap();
        std::fs::write(&hosts, "m1 u@m1 10\ngone unreachable 4\n").unwrap();
        // A builds that writes down each command the host runs it with.
        let program = scratch.dir.join("builds");
        std::fs::write(&program, "#!/bin/sh\necho \"$*\" >> \"$HOME/ran.txt\"\n").unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        let Err(crate::fail::Fail::Message(message)) = install_on_hosts(&places, &ssh, &program)
        else {
            panic!("expected a failure for the host that does not answer");
        };
        assert!(message.contains("host gone:"), "{message}");
        assert!(!message.contains("host m1"), "{message}");
        assert_eq!(
            std::fs::read(home.join(".local/bin/builds")).unwrap(),
            std::fs::read(&program).unwrap()
        );
        assert_eq!(
            std::fs::read_to_string(home.join("ran.txt")).unwrap(),
            "host setup-here --worker m1 --simulators 1\n"
        );
    }
}
