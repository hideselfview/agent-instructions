//! `builds install`: puts `builds` on PATH, creates the shared caches and the
//! links to them, runs the cleanup service and the NativeLink service under
//! launchd, unloads the launchd jobs of the build machinery that Bazel
//! replaced (retired_services.rs), points Xcode's default DerivedData at the
//! volume, and copies the program to every recorded host. `builds install` runs from a fresh build,
//! never from the installed binary (that fails: it would copy itself onto
//! itself); it changes only what differs.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::checkout::absolute_link_target;
use crate::fail;
use crate::fail::{Context, Result};
use crate::output::note;
use crate::places::Places;
use crate::shared_caches::SHARED_CACHES;
use crate::system::Program;
use crate::text::tilde;
use crate::tool::Tool;

/// The lines of <text> that say something to the program reading it: not
/// blank, not a comment (`#` in TOML, `<!-- -->` in a plist). A comment once
/// named the tool's own path, and moving the tool must not count as a change
/// of settings: rewriting a job's plist loads the job again.
fn settings(text: &str) -> Vec<&str> {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#') && !line.starts_with("<!--"))
        .collect()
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

/// Copies <builds>, this program, to ~/.local/bin and restarts the dashboards
/// with it. Sets <on_path> once the copy is there, so a
/// caller whose later step fails knows which builds PATH runs.
fn put_on_path(places: &Places, builds: &Path, on_path: &Cell<bool>) -> Result<()> {
    let home = &places.home;
    let bin = crate::links::bin(home);
    std::fs::create_dir_all(&bin).context(|| format!("creating {}", bin.display()))?;
    require_new_build(builds, &bin.join("builds"))?;
    put_in(&bin, builds, "builds")?;
    on_path.set(true);
    crate::daemon::restart::run(places)?;
    Ok(())
}

/// Moves a host's stored state to this program's format
/// (`install_gate::FORMAT`), as install does on this Mac: takes the install
/// lock, closes the gates and waits for every use of the state that the
/// earlier program holds, then stamps the format. A host keeps no store and none
/// of the records that a format change has moved, so nothing else moves with
/// the stamp. <say> gets each line for the person.
pub fn move_host_state(places: &crate::places::Places, say: &mut dyn FnMut(String)) -> Result<()> {
    std::fs::create_dir_all(places.install_dir())
        .context(|| format!("creating {}", places.install_dir().display()))?;
    let installing = crate::install_gate::begin(places, say)?;
    if crate::install_gate::has_this_format(places)? {
        return Ok(());
    }
    let closed = installing.close(true, say)?;
    crate::install_gate::stamp_this_format(places)?;
    drop(closed);
    Ok(())
}

/// Moves this Mac's stored state to format 19 (install_gate.rs `FORMAT`),
/// which has no record of who holds each host's things: moves a pause from
/// that record's folder (`reservations`, beside the hosts file) to
/// `Places::pause_file`, deletes the folder, and leaves in the file of the
/// simulator device count only that count.
fn move_to_format_19(places: &crate::places::Places) -> Result<()> {
    // Read before anything moves, so a file that names no rule leaves the
    // state as it was.
    let file = places.live_rule_file();
    let count = match std::fs::read_to_string(&file) {
        Ok(text) => Some(format_18_device_count(&file, &text)?),
        Err(error) if crate::fail::gone(&error) => None,
        Err(error) => crate::fail!("reading {}: {error}", file.display()),
    };
    let record = crate::host::hosts_file(places).with_file_name("reservations");
    let paused = record.join("paused");
    match std::fs::rename(&paused, places.pause_file()) {
        Ok(()) => {}
        Err(error) if crate::fail::gone(&error) => {}
        Err(error) => crate::fail!("moving {}: {error}", paused.display()),
    }
    match std::fs::remove_dir_all(&record) {
        Ok(()) => {}
        Err(error) if crate::fail::gone(&error) => {}
        Err(error) => crate::fail!("deleting {}: {error}", record.display()),
    }
    match count {
        Some(count) => crate::simulator_devices::set_count(places, count),
        None => Ok(()),
    }
}

/// The simulator device count of the format 18 rule that the first line of
/// <text>, the file <file>, names: words joined with `+`, applied in order,
/// where `devices-N` sets the count and `before-2026-12-08` sets it back to 1.
fn format_18_device_count(file: &std::path::Path, text: &str) -> Result<usize> {
    let mut count = 1;
    for word in text.lines().next().unwrap_or("").trim().split('+') {
        let named = word
            .strip_prefix("devices-")
            .and_then(|digits| digits.parse::<usize>().ok())
            .filter(|count| *count >= 1);
        count = match named {
            Some(named) => named,
            None if word == "before-2026-12-08" => 1,
            None => crate::fail!(
                "{}: a rule's name is words joined with +: devices-<N>, before-2026-12-08; not {word:?}",
                file.display()
            ),
        };
    }
    Ok(count)
}

/// How `replace_program` ended.
enum Replaced {
    /// It put this program on PATH.
    Put,
    /// A store has another schema than this program's, or the state another
    /// format, and this is not the waiter of a pending install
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
/// changes a store in another way, or the state, moves them only when it is
/// the <waiter> of a pending install (install_pending.rs); otherwise the
/// install is pending. A waiter's install runs only while the pending install
/// is this program's. Every install that puts its program on PATH clears the
/// pending install. Gives <say> each line it has for the person.
fn replace_program(
    places: &crate::places::Places,
    (put, waiter): (impl FnOnce() -> Result<()>, bool),
    say: &mut dyn FnMut(String),
) -> Result<Replaced> {
    let installing = crate::install_gate::begin(places, say)?;
    if waiter && crate::install_pending::pending(places)?.as_deref() != Some(env!("BUILDS_SOURCE"))
    {
        return Ok(Replaced::NotPending);
    }
    let keeps_format = crate::install_gate::has_this_format(places)?;
    let moves = crate::migrate::stores_move(places)?;
    if moves != crate::migrate::StoresMove::Changes && keeps_format {
        if moves == crate::migrate::StoresMove::Adds {
            // This program's schema only adds to each store's, so the
            // earlier builds reads and writes a moved store as it did (db.rs
            // `require_stamp`): no command waits, and each one goes on with the earlier builds. SQLite makes each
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
    if !waiter {
        return Ok(Replaced::Pending(Box::new(installing)));
    }
    // No builds command uses the stores from closing the gates until the new
    // program is on PATH, so none writes a store of another schema. Install
    // waits for each job that reads the state only when it changes the
    // format (install_gate.rs `Installing::close`). The waiter runs apart
    // from every builds command, so none of them waits for it.
    let closed = installing.close(!keeps_format, say)?;
    crate::migrate::migrate_stores(places)?;
    let format = crate::install_gate::format_of(places)?;
    if format < 19 {
        move_to_format_19(places)?;
    }
    crate::install_gate::stamp_this_format(places)?;
    put()?;
    crate::install_pending::clear(places)?;
    drop(closed);
    Ok(Replaced::Put)
}

/// `builds install [--waiter]`. An install of a program that moves a store or
/// the stored state is pending: it records itself, starts its waiter and
/// returns (install_pending.rs). The waiter is this command with <waiter>: it
/// installs, and records how it failed when it fails, since no caller waits
/// for it.
pub fn cmd_install(tool: &Tool, waiter: bool) -> Result<()> {
    let places = &tool.places;
    if !waiter {
        let replaced = replace(tool, false, &Cell::new(false))?;
        return finish(tool, replaced);
    }
    let _folder = crate::install_pending::adopt_folder_hold()?;
    let _waiter = crate::install_pending::take_waiter(places)?;
    let on_path = Cell::new(false);
    let installed = replace(tool, true, &on_path).and_then(|replaced| finish(tool, replaced));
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
/// and is not the <waiter> (`replace_program`).
fn replace(tool: &Tool, waiter: bool, on_path: &Cell<bool>) -> Result<Replaced> {
    let places = &tool.places;
    replace_program(
        places,
        (|| put_on_path(places, &tool.program, on_path), waiter),
        &mut |line| note(line),
    )
}

/// The rest of the install once `replace` returned <replaced>: what an
/// install does with its program on PATH, or the record and the waiter of
/// a pending install.
fn finish(tool: &Tool, replaced: Replaced) -> Result<()> {
    let places = &tool.places;
    match replaced {
        Replaced::Put => install_the_rest(tool)?,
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
/// cleanup service, the NativeLink service's server and worker
/// (nativelink_service.rs), the removal of the retired jobs
/// (retired_services.rs), Xcode's DerivedData, and the same builds on every
/// host.
fn install_the_rest(tool: &Tool) -> Result<()> {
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
    crate::cleanup_service::install(&tool.places, &tool.system)?;
    crate::nativelink_service::install(
        &tool.places,
        &tool.system,
        &crate::nativelink_service::Here::this_mac(&tool.places, &tool.system)?,
    )?;
    crate::retired_services::remove(home, &tool.system, tool.places.uid, &mut |line| note(line))?;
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
    install_on_hosts(&tool.places, &tool.system, &tool.ssh(), &tool.program)
}

/// Installs the NativeLink service on this Mac and on every host as the
/// record of the server's Mac says (nativelink_server.rs), first on
/// <server>, that Mac, so the server runs before the other Macs' relays
/// carry their connections to it.
pub fn set_up_nativelink(tool: &Tool, server: &str) -> Result<()> {
    let here = || {
        crate::nativelink_service::install(
            &tool.places,
            &tool.system,
            &crate::nativelink_service::Here::this_mac(&tool.places, &tool.system)?,
        )
    };
    let hosts = || install_on_hosts(&tool.places, &tool.system, &tool.ssh(), &tool.program);
    if server == crate::host::LOCAL {
        here()?;
        hosts()
    } else {
        hosts()?;
        here()
    }
}

/// Installs <builds>, this build, on every recorded host
/// (`host_setup::install_on_host`): copies it there and has it set the host
/// up (`builds host setup-here`), so a change of the host's services reaches
/// it when it lands. The function tries every host first, then fails and
/// names each host it could not install on. `builds health` reports a host
/// that runs a different builds until a later install or `builds host setup`
/// fixes it.
fn install_on_hosts(
    places: &crate::places::Places,
    system: &crate::system::System,
    ssh: &crate::host::Ssh,
    builds: &Path,
) -> Result<()> {
    let hosts = crate::host::read_remote(places)?;
    let installed = crate::checkout::parallel_map(&hosts, |host| {
        let target = host
            .target
            .as_deref()
            .expect("a recorded host has a target");
        crate::host::read_probe(ssh, Some(target)).map_err(crate::fail::Fail::Message)?;
        crate::host_setup::install_on_host(places, system, ssh, host, builds)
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

    #[test]
    fn a_comment_is_no_setting() {
        assert_eq!(
            settings("# Written by builds install (/Users/x/builds).\n<key>A</key>\n"),
            settings("<!-- Written by builds install. -->\n  <key>A</key>\n")
        );
        assert_ne!(settings("<key>A</key>\n"), settings("<key>B</key>\n"));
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
    const PATIENCE: std::time::Duration = std::time::Duration::from_secs(30);

    /// Runs `replace_program` on a thread with no holder, and sends what it
    /// says, when it puts the program on PATH and when it returns. With
    /// <waiter>, the thread is the waiter of a pending install.
    fn installing_as(
        places: &crate::places::Places,
        waiter: bool,
    ) -> (
        std::thread::JoinHandle<()>,
        std::sync::mpsc::Receiver<Event>,
    ) {
        let (events, received) = std::sync::mpsc::channel();
        let places = places.clone();
        let install = std::thread::spawn(move || {
            let put = events.clone();
            let say = &mut |line| events.send(Event::Said(line)).unwrap();
            let replaced = replace_program(
                &places,
                (
                    move || {
                        put.send(Event::Put).unwrap();
                        Ok(())
                    },
                    waiter,
                ),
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

    /// `installing_as` for an install that no waiter runs.
    fn installing(
        places: &crate::places::Places,
    ) -> (
        std::thread::JoinHandle<()>,
        std::sync::mpsc::Receiver<Event>,
    ) {
        installing_as(places, false)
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
        let store = crate::migrate::tests::store_before_no_build_records(&places.lists.join("bae"));
        std::fs::create_dir_all(places.install_dir()).unwrap();
        crate::install_gate::stamp_this_format(&places).unwrap();
        let held = hook_run(&places, 11);
        crate::install_pending::record(&places, env!("BUILDS_SOURCE")).unwrap();
        let (install, events) = installing_as(&places, true);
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

    /// The move to format 19 keeps a pause, deletes the record of who holds
    /// each host's things, and leaves in the device count's file only the
    /// count; a second move finds nothing to do.
    #[test]
    fn the_move_to_format_19_keeps_the_pause_and_the_device_count() {
        let scratch = crate::testing::Scratch::new("install-format-19");
        let places = scratch.places();
        let record = crate::host::hosts_file(&places).with_file_name("reservations");
        std::fs::create_dir_all(&record).unwrap();
        std::fs::write(record.join("paused"), "me\t1000\twhy\n").unwrap();
        std::fs::write(record.join("reserved.1.1"), "").unwrap();
        std::fs::create_dir_all(places.live_rule_file().parent().unwrap()).unwrap();
        std::fs::write(places.live_rule_file(), "before-2026-12-08+devices-2\n").unwrap();
        move_to_format_19(&places).unwrap();
        move_to_format_19(&places).unwrap();
        assert!(!record.exists());
        assert_eq!(crate::pause::read(&places).unwrap().unwrap().by, "me");
        assert_eq!(crate::simulator_devices::count(&places).unwrap(), 2);
    }

    /// A device count's file that names no rule fails the move to format 19,
    /// which changes nothing.
    #[test]
    fn the_move_to_format_19_refuses_a_file_that_names_no_rule() {
        let scratch = crate::testing::Scratch::new("install-format-19-bad");
        let places = scratch.places();
        let record = crate::host::hosts_file(&places).with_file_name("reservations");
        std::fs::create_dir_all(&record).unwrap();
        std::fs::create_dir_all(places.live_rule_file().parent().unwrap()).unwrap();
        for bad in ["", "devices-0\n", "before-2026-12-08+cores-4\n"] {
            std::fs::write(places.live_rule_file(), bad).unwrap();
            let said = move_to_format_19(&places).unwrap_err().text();
            assert!(said.contains("live-rule"), "{said}");
            assert_eq!(
                std::fs::read_to_string(places.live_rule_file()).unwrap(),
                bad
            );
            assert!(record.exists());
        }
    }

    /// A waiter whose version the record does not name installs nothing: a
    /// later install's waiter runs that one.
    #[test]
    fn a_waiter_of_an_install_that_is_no_longer_pending_installs_nothing() {
        let (_scratch, places) = places_with_current_stores("install-format-superseded");
        std::fs::write(places.install_dir().join("format"), "0\n").unwrap();
        crate::install_pending::record(&places, "later").unwrap();
        let (install, events) = installing_as(&places, true);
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
        let (install, events) = installing_as(&places, true);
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
    /// setup-here`. The install fails with an error that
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
        std::fs::write(&hosts, "m1 u@10.77.0.2 10\ngone unreachable 4\n").unwrap();
        crate::nativelink_server::record(&places, "m1").unwrap();
        // A builds that writes down each command the host runs it with.
        let program = scratch.dir.join("builds");
        std::fs::write(&program, "#!/bin/sh\necho \"$*\" >> \"$HOME/ran.txt\"\n").unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        let Err(crate::fail::Fail::Message(message)) =
            install_on_hosts(&places, &scratch.system(), &ssh, &program)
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
            "host setup-here --worker m1 --simulators 1 --core-share 70 --worker-cache 10 --nativelink-server 10.77.0.2 --nativelink-serves\n"
        );
    }
}
