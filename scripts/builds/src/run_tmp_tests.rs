use super::*;
use crate::host::LOCAL;
use crate::testing::Scratch;

fn local_host() -> Host {
    Host {
        name: LOCAL.to_string(),
        target: None,
        cores: 10,
    }
}

#[test]
fn a_run_that_starts_build_work_gets_a_folder_on_the_volume_that_its_end_deletes() {
    let scratch = Scratch::new("run-tmp-enter");
    let places = scratch.places();
    let held = enter(&places, Command::Bazel)
        .unwrap()
        .expect("bazel starts build work");
    let tmpdir = std::path::PathBuf::from(std::env::var_os("TMPDIR").unwrap());
    assert_eq!(tmpdir, held.folder);
    assert_eq!(tmpdir.parent().unwrap(), places.root.join(FOLDER));
    let id = tmpdir.file_name().unwrap().to_string_lossy().into_owned();
    assert!(id.starts_with(&format!("{}-", std::process::id())), "{id}");
    assert!(tmpdir.is_dir());
    drop(held);
    assert!(!tmpdir.exists());
}

#[test]
fn a_command_that_starts_no_build_work_gets_no_folder() {
    let scratch = Scratch::new("run-tmp-none");
    let places = scratch.places();
    for command in [
        Command::Fix,
        Command::Item(crate::command::item::List),
        Command::Shots(crate::command::shots::Findings),
        Command::Shots(crate::command::shots::CheckProgram),
    ] {
        assert!(enter(&places, command).unwrap().is_none(), "{command:?}");
    }
    assert!(!places.root.join(FOLDER).exists());
}

#[test]
fn a_run_replaces_relative_tmpdir_and_an_unreadable_tmpdir_outside_the_run_folders() {
    use std::os::unix::fs::symlink;

    let scratch = Scratch::new("run-tmp-replace");
    let mut places = scratch.places();
    std::fs::create_dir_all(places.root.join(".tmp/1-2")).unwrap();
    let outside = scratch.dir.join("loop");
    symlink(&outside, &outside).unwrap();
    places.tmpdir = Some(PathBuf::from(".tmp/1-2"));
    let relative = enter(&places, Command::Bazel)
        .unwrap()
        .expect("bazel gets its own folder");
    assert!(relative.folder.is_absolute());
    drop(relative);

    places.tmpdir = Some(outside);
    let unreadable = enter(&places, Command::Bazel)
        .unwrap()
        .expect("bazel gets its own folder");
    assert!(unreadable.folder.starts_with(places.root.join(FOLDER)));
}

#[test]
fn a_run_inside_a_run_makes_no_folder_of_its_own() {
    let scratch = Scratch::new("run-tmp-nested");
    let mut places = scratch.places();
    let outer = places.root.join(FOLDER).join("12-34");
    std::fs::create_dir_all(&outer).unwrap();
    places.tmpdir = Some(outer.clone());
    assert!(enter(&places, Command::Bazel).unwrap().is_none());
    // A folder that its run already deleted names no run.
    std::fs::remove_dir_all(&outer).unwrap();
    assert!(enter(&places, Command::Bazel).unwrap().is_some());
}

#[test]
fn a_run_with_no_build_volume_fails_instead_of_writing_to_the_system_temp_folder() {
    let scratch = Scratch::new("run-tmp-unmounted");
    let mut places = scratch.places();
    places.root = scratch.dir.join("not-mounted");
    let said = enter(&places, Command::Bazel).unwrap_err().text();
    assert!(said.contains("is not mounted"), "{said}");
}

/// A run folder named for a process that ended, one for this process, and an
/// entry builds did not make.
fn folders(places: &Places) -> (std::path::PathBuf, std::path::PathBuf, std::path::PathBuf) {
    let mut ended = std::process::Command::new("true").spawn().unwrap();
    let gone = ended.id();
    ended.wait().unwrap();
    let parent = places.root.join(FOLDER);
    let make = |name: String| {
        let folder = parent.join(name);
        std::fs::create_dir_all(folder.join("inside")).unwrap();
        folder
    };
    (
        make(format!("{gone}-1")),
        make(crate::remote::job_id()),
        make("not-a-run".to_string()),
    )
}

#[test]
fn the_sweep_deletes_the_folders_of_runs_that_ended_and_reports_what_no_run_made() {
    let scratch = Scratch::new("run-tmp-sweep");
    let places = scratch.places();
    let (finished, running, stray) = folders(&places);
    let swept = sweep(
        &places,
        &crate::testing::no_ssh(),
        &local_host(),
        &Holders::read().unwrap(),
    )
    .unwrap();
    assert_eq!(swept.deleted, [finished.display().to_string()]);
    assert_eq!(swept.unexpected, ["not-a-run"]);
    assert!(!finished.exists() && running.is_dir() && stray.is_dir());
}

#[test]
fn the_sweep_deletes_a_folder_whose_inner_folder_has_no_write_permission() {
    use std::os::unix::fs::PermissionsExt;
    let scratch = Scratch::new("run-tmp-sweep-readonly");
    let places = scratch.places();
    let (finished, _, _) = folders(&places);
    std::fs::set_permissions(
        finished.join("inside"),
        std::fs::Permissions::from_mode(0o555),
    )
    .unwrap();
    let swept = sweep(
        &places,
        &crate::testing::no_ssh(),
        &local_host(),
        &Holders::read().unwrap(),
    )
    .unwrap();
    assert_eq!(swept.deleted, [finished.display().to_string()]);
    assert!(swept.undeleted.is_empty(), "{:?}", swept.undeleted);
    assert!(!finished.exists());
}
