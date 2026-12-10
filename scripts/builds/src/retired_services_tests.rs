use super::*;

/// A stand-in launchctl that lists the jobs named by the files in <loaded>,
/// writes each call to <calls> and, at `bootout`, deletes the job's file from
/// <loaded>.
fn launchctl(scratch: &crate::testing::Scratch, loaded: &Path, calls: &Path) -> System {
    scratch.stand_in(
        "launchctl",
        &format!(
            "echo \"$*\" >> '{calls}'\nlabel=${{2##*/}}\ncase \"$1\" in\nprint) [ -e '{loaded}'/\"$label\" ] || exit 113; printf '\\tstate = running\\n\\tpid = 12\\n' ;;\nbootout) rm '{loaded}'/\"$label\" ;;\nesac\n",
            calls = calls.display(),
            loaded = loaded.display()
        ),
    );
    scratch.system()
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
    assert_eq!(said.len(), 2, "{said:?}");

    std::fs::remove_file(&calls).unwrap();
    remove(&home, &system, 501, &mut |line| panic!("{line}")).unwrap();
    assert!(!calls.exists(), "a second install ran launchctl");
}
