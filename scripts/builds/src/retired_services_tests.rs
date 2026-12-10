use super::*;
use std::path::PathBuf;

/// A stand-in launchctl that lists the jobs named by the files in <loaded>,
/// writes each call to <calls> and, at `bootout`, deletes the job's file from
/// <loaded>. A file `print` or `bootout` in <loaded> makes that action fail
/// as launchctl fails for a domain it cannot reach.
fn launchctl(scratch: &crate::testing::Scratch, loaded: &Path, calls: &Path) -> System {
    scratch.stand_in(
        "launchctl",
        &format!(
            "echo \"$*\" >> '{calls}'\nlabel=${{2##*/}}\n[ -e '{loaded}'/\"$1\" ] && {{ echo 'Bad request.' >&2; exit 112; }}\ncase \"$1\" in\nprint) [ -e '{loaded}'/\"$label\" ] || exit 113; printf '\\tstate = running\\n\\tpid = 12\\n' ;;\nbootout) rm '{loaded}'/\"$label\" ;;\nesac\n",
            calls = calls.display(),
            loaded = loaded.display()
        ),
    );
    scratch.system()
}

/// A scratch Mac whose launchd runs the token pool from its job file: the
/// scratch folder, the home folder, the stand-in launchctl's folder of
/// loaded jobs and the system that runs that launchctl.
fn token_pool_loaded(name: &str) -> (crate::testing::Scratch, PathBuf, PathBuf, System) {
    let scratch = crate::testing::Scratch::new(name);
    let home = scratch.dir.join("home");
    let agents = home.join("Library/LaunchAgents");
    std::fs::create_dir_all(&agents).unwrap();
    std::fs::write(agents.join("local.builds-token-pool.plist"), "").unwrap();
    let loaded = scratch.dir.join("loaded");
    std::fs::create_dir_all(&loaded).unwrap();
    std::fs::write(loaded.join("local.builds-token-pool"), "").unwrap();
    let calls = scratch.dir.join("calls");
    let system = launchctl(&scratch, &loaded, &calls);
    (scratch, home, loaded, system)
}

/// A `launchctl print` that fails for another reason than a job launchd has
/// not loaded fails the install, which then neither stops the job nor
/// deletes its file, and says nothing of it.
#[test]
fn a_failed_print_fails_the_install_and_keeps_the_job() {
    let (_scratch, home, loaded, system) = token_pool_loaded("retired-print-fails");
    std::fs::write(loaded.join("print"), "").unwrap();
    let error = remove(&home, &system, 501, &mut |line| panic!("{line}"))
        .unwrap_err()
        .text();
    assert!(
        error.contains("launchctl print gui/501/local.builds-token-pool failed")
            && error.contains("Bad request."),
        "{error}"
    );
    assert!(
        home.join("Library/LaunchAgents/local.builds-token-pool.plist")
            .exists()
    );
    assert!(loaded.join("local.builds-token-pool").exists());
}

/// A `launchctl bootout` that fails while launchd still runs the job fails
/// the install, which keeps the job's file and says nothing of it.
#[test]
fn a_failed_bootout_fails_the_install_and_keeps_the_job_file() {
    let (_scratch, home, loaded, system) = token_pool_loaded("retired-bootout-fails");
    std::fs::write(loaded.join("bootout"), "").unwrap();
    let error = remove(&home, &system, 501, &mut |line| panic!("{line}"))
        .unwrap_err()
        .text();
    assert!(
        error.contains("launchctl bootout gui/501/local.builds-token-pool failed"),
        "{error}"
    );
    assert!(
        home.join("Library/LaunchAgents/local.builds-token-pool.plist")
            .exists()
    );
}

/// Install unloads a retired job that launchd runs and deletes its file,
/// deletes the file of one launchd has not loaded, passes over a job whose
/// file is gone, and leaves every other job alone.
#[test]
fn unloads_and_deletes_each_retired_job_whose_file_exists() {
    let scratch = crate::testing::Scratch::new("retired-services");
    let home = scratch.dir.join("home");
    let agents = home.join("Library/LaunchAgents");
    std::fs::create_dir_all(&agents).unwrap();
    for label in [
        "local.builds-token-pool",
        "local.sccache-server",
        "local.builds-cleanup",
    ] {
        std::fs::write(agents.join(format!("{label}.plist")), "").unwrap();
    }
    let loaded = scratch.dir.join("loaded");
    std::fs::create_dir_all(&loaded).unwrap();
    for label in ["local.builds-token-pool", "local.builds-cleanup"] {
        std::fs::write(loaded.join(label), "").unwrap();
    }
    let calls = scratch.dir.join("calls");
    let system = launchctl(&scratch, &loaded, &calls);
    let mut said = Vec::new();
    remove(&home, &system, 501, &mut |line| said.push(line)).unwrap();
    let mut left: Vec<String> = std::fs::read_dir(&agents)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    left.sort();
    assert_eq!(left, ["local.builds-cleanup.plist"]);
    assert!(
        loaded.join("local.builds-cleanup").exists(),
        "install stopped a job that is not retired"
    );
    let ran = std::fs::read_to_string(&calls).unwrap();
    assert!(
        ran.contains("bootout gui/501/local.builds-token-pool\n"),
        "{ran}"
    );
    assert!(
        !ran.contains("bootout gui/501/local.sccache-server\n"),
        "{ran}"
    );
    assert!(!ran.contains("local.sccache-shared"), "{ran}");
    assert_eq!(
        said,
        [
            "unloaded and deleted the launchd job local.builds-token-pool, which the build machinery that Bazel replaced ran",
            "deleted the launchd job local.sccache-server, which the build machinery that Bazel replaced ran",
        ]
    );

    std::fs::remove_file(&calls).unwrap();
    remove(&home, &system, 501, &mut |line| panic!("{line}")).unwrap();
    assert!(!calls.exists(), "a second install ran launchctl");
}
