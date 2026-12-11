use super::*;

#[test]
fn the_launchd_job_runs_cleanup_on_a_timer_and_never_keeps_alive() {
    let text = &plist(
        Path::new("/h/.local/bin/builds"),
        Path::new("/h/Library/Logs/builds-cleanup.log"),
    );
    assert!(text.contains("<string>/h/.local/bin/builds</string>"));
    assert!(text.contains("<string>cleanup</string>\n  </array>"));
    assert!(!text.contains("StartInterval</key>"), "{text}");
    let hours: Vec<&str> = text
        .split("<key>Hour</key>\n      <integer>")
        .skip(1)
        .map(|rest| rest.split('<').next().unwrap())
        .collect();
    assert_eq!(hours, ["0", "6", "12", "18"], "{text}");
    assert!(!text.contains("KeepAlive"));
}

/// A stand-in launchctl with a loaded job whose `launchctl print` is the
/// text in <state>/job, and that logs each `bootout` and `bootstrap` to
/// <state>/calls: a `bootstrap` loads the first program the job's file names,
/// not running.
fn launchd(scratch: &crate::testing::Scratch, job: &str) -> std::path::PathBuf {
    let state = scratch.dir.join("launchd");
    std::fs::create_dir_all(&state).unwrap();
    std::fs::write(state.join("job"), job).unwrap();
    scratch.stand_in(
        "launchctl",
        &format!(
            r#"state={state}
case "$1" in
  print) [ -f "$state/job" ] || exit 113; cat "$state/job" ;;
  bootout) echo bootout >> "$state/calls"; rm -f "$state/job" ;;
  bootstrap)
    echo bootstrap >> "$state/calls"
    program=$(sed -n 's:.*<string>\(/[^<]*\)</string>.*:\1:p' "$3" | head -1)
    printf '\tstate = not running\n\tprogram = %s\n' "$program" > "$state/job" ;;
  *) echo "$@" >> "$state/calls" ;;
esac
"#,
            state = state.display()
        ),
    );
    state
}

/// Writes the job's file that names <program>, where `repair` reads it.
fn write_job_file(places: &crate::places::Places, program: &str) {
    let path = places.home.join(job_file());
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(
        path,
        plist(Path::new(program), Path::new("/h/Library/Logs/x.log")),
    )
    .unwrap();
}

fn calls(state: &Path) -> String {
    std::fs::read_to_string(state.join("calls")).unwrap_or_default()
}

#[test]
fn a_job_file_names_its_program() {
    let text = plist(Path::new("/h/a/builds"), Path::new("/h/log"));
    assert_eq!(program_of(&text), Some("/h/a/builds"));
    assert_eq!(program_of("<plist/>"), None);
}

#[test]
fn a_job_that_launchd_loaded_with_another_program_is_loaded_again() {
    let scratch = crate::testing::Scratch::new("cleanup-stale");
    let places = scratch.places();
    let state = launchd(
        &scratch,
        "\tstate = spawn failed\n\tprogram = /old/builds\n\tlast exit code = 78: EX_CONFIG\n",
    );
    write_job_file(&places, "/new/builds");
    let said = repair(&places, &scratch.system()).unwrap().unwrap();
    assert!(said.contains("program /old/builds"), "{said}");
    assert_eq!(calls(&state), "bootout\nbootstrap\n");
    assert_eq!(repair(&places, &scratch.system()).unwrap(), None);
    assert_eq!(
        calls(&state),
        "bootout\nbootstrap\n",
        "a second repair loaded the job"
    );
}

#[test]
fn a_job_that_cannot_spawn_its_current_program_is_loaded_again() {
    let scratch = crate::testing::Scratch::new("cleanup-spawn");
    let places = scratch.places();
    let state = launchd(
        &scratch,
        "\tstate = spawn failed\n\tprogram = /new/builds\n\tlast exit code = 78: EX_CONFIG\n",
    );
    write_job_file(&places, "/new/builds");
    assert!(repair(&places, &scratch.system()).unwrap().is_some());
    assert_eq!(calls(&state), "bootout\nbootstrap\n");
}

#[test]
fn a_job_that_runs_its_program_or_is_not_loaded_is_left_alone() {
    let scratch = crate::testing::Scratch::new("cleanup-fine");
    let places = scratch.places();
    let state = launchd(
        &scratch,
        "\tstate = not running\n\tprogram = /new/builds\n\tlast exit code = 1\n",
    );
    write_job_file(&places, "/new/builds");
    assert_eq!(repair(&places, &scratch.system()).unwrap(), None);
    std::fs::remove_file(state.join("job")).unwrap();
    assert_eq!(repair(&places, &scratch.system()).unwrap(), None);
    assert_eq!(calls(&state), "");
}

#[test]
fn the_manager_knows_whether_launchd_runs_a_program() {
    let scratch = crate::testing::Scratch::new("cleanup-program");
    launchd(&scratch, "\tstate = not running\n\tprogram = /a/builds\n");
    let uid = scratch.places().uid;
    let system = scratch.system();
    assert!(
        MANAGER
            .runs_program(&system, uid, Path::new("/a/builds"))
            .unwrap()
    );
    assert!(
        !MANAGER
            .runs_program(&system, uid, Path::new("/b/builds"))
            .unwrap()
    );
}

#[test]
fn a_running_cleanup_is_not_stopped_by_a_repair() {
    let scratch = crate::testing::Scratch::new("cleanup-running");
    let places = scratch.places();
    let state = launchd(
        &scratch,
        "\tstate = running\n\tprogram = /old/builds\n\tpid = 1\n",
    );
    write_job_file(&places, "/new/builds");
    let _running = crate::cleanup::hold(&places).unwrap().unwrap();
    let said = repair(&places, &scratch.system()).unwrap().unwrap();
    assert!(said.contains("a cleanup runs or an install"), "{said}");
    assert_eq!(calls(&state), "");
}

#[test]
fn a_loaded_job_with_no_program_is_an_error_not_a_reload() {
    let scratch = crate::testing::Scratch::new("cleanup-no-program");
    let places = scratch.places();
    let state = launchd(&scratch, "\tstate = not running\n");
    write_job_file(&places, "/new/builds");
    let error = repair(&places, &scratch.system()).unwrap_err().text();
    assert!(error.contains("printed no program"), "{error}");
    assert_eq!(calls(&state), "");
}
