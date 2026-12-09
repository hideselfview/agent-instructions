//! The second sccache server of a Mac that uses the shared compile cache
//! (shared_cache.rs). It runs under launchd beside the main server
//! (service_manager.rs), listens on `sccache::LOCAL_PORT`, and has the disk
//! cache as its only level, so it compiles and caches the same way whether or
//! not the shared cache answers. A run that starts while the shared cache
//! does not answer compiles through it (`Role::run_port`).
//!
//! `install::run_sccache_server` calls `install` on each install and host
//! setup. A Mac with no shared cache has no second server, and `install`
//! removes one it had.

use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::time::{Duration, Instant};

use crate::fail;
use crate::fail::{Context, Result};
use crate::host_platform::Os;
use crate::output::note;
use crate::places::Places;
use crate::sccache::LOCAL_PORT;
use crate::service_manager::{LOCAL_LABEL, LOCAL_LOG_FILE, Manager};

/// How long the server may take to listen after builds starts it.
const START_LIMIT: Duration = Duration::from_secs(10);

fn manager() -> Manager {
    Manager {
        os: Os::Mac,
        label: LOCAL_LABEL,
    }
}

fn listening() -> bool {
    TcpStream::connect_timeout(
        &SocketAddr::from((Ipv4Addr::LOCALHOST, LOCAL_PORT)),
        Duration::from_millis(500),
    )
    .is_ok()
}

/// Makes this Mac's second server run when <shared> says the Mac uses the
/// shared cache, and stops it and deletes its job file when it does not. A
/// server that already runs under the job file's current text is left
/// running. Fails, with the end of the server's log, when it does not listen
/// `START_LIMIT` after builds started it. Does nothing on Linux.
pub fn install(
    places: &Places,
    system: &crate::system::System,
    shared: Option<&crate::shared_cache::Role>,
) -> Result<()> {
    if Os::here() != Os::Mac {
        return Ok(());
    }
    let (home, uid) = (places.home.as_path(), places.uid);
    let manager = manager();
    let job_path = home.join(format!("Library/LaunchAgents/{LOCAL_LABEL}.plist"));
    let job = manager.read_job(system, uid)?;
    if shared.is_none() {
        if job.is_some() {
            manager.stop(system, uid)?;
            note("stopped the second sccache server: no host serves a shared compile cache");
        }
        return crate::whole_file::remove_if_present(&job_path).map(|_| ());
    }
    let Some(sccache) = crate::install::on_path("sccache") else {
        fail!("sccache is not installed")
    };
    let log = home.join(LOCAL_LOG_FILE);
    for dir in [
        job_path.parent().expect("the job file has a folder"),
        log.parent().expect("the log has a folder"),
    ] {
        std::fs::create_dir_all(dir).context(|| format!("creating {}", dir.display()))?;
    }
    let changed = crate::install::write_if_changed(
        &job_path,
        &Manager::local_job_text(&sccache, home, &places.sccache_tmp()),
    )?;
    let running = job.as_ref().and_then(|job| job.running_pid()).is_some();
    if !changed && running && listening() {
        return Ok(());
    }
    if job.is_some() {
        manager.stop(system, uid)?;
    }
    manager.start(system, uid, &job_path)?;
    let start = Instant::now();
    while !listening() {
        if start.elapsed() >= START_LIMIT {
            fail!(
                "the second sccache server does not listen on port {LOCAL_PORT} {} seconds after builds started it: {}. Its log is ~/{LOCAL_LOG_FILE}",
                START_LIMIT.as_secs(),
                crate::install::last_lines(&log)
            );
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    note(format!(
        "started the second sccache server on port {LOCAL_PORT} ({})",
        job_path.display()
    ));
    Ok(())
}
