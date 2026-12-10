use super::*;
use crate::testing::{Scratch, git, repo};

/// A checkout at <top> whose step `bridge` reads `src/` and writes `out/lib`
/// and `gen/*.kt`, by running `make.sh`, which counts its runs in `runs`
/// (ignored).
fn checkout(top: &Path) -> (Stored, Vec<String>) {
    checkout_running(top, "echo run >> runs")
}

/// `checkout` whose `make.sh` runs <count> where it counts its run.
fn checkout_running(top: &Path, count: &str) -> (Stored, Vec<String>) {
    repo(top, "out\ngen\nruns\n");
    std::fs::create_dir_all(top.join("src")).unwrap();
    std::fs::write(top.join("src/a.rs"), "one").unwrap();
    std::fs::write(
        top.join("make.sh"),
        format!("#!/bin/sh\nset -e\n{count}\nmkdir -p out gen\ncat src/a.rs > out/lib\necho k > gen/A.kt\necho k > gen/B.kt\n"),
    )
    .unwrap();
    std::fs::set_permissions(
        top.join("make.sh"),
        std::os::unix::fs::PermissionsExt::from_mode(0o755),
    )
    .unwrap();
    git(top, &["add", "src", "make.sh"]);
    git(top, &["commit", "-q", "-m", "Sources"]);
    let stored = Stored {
        inputs: vec!["src".into(), "make.sh".into()],
        outputs: vec!["out/lib".into(), "gen/*.kt".into()],
        env: vec![],
        deps: vec![],
    };
    (stored, vec!["./make.sh".into()])
}

fn runs(top: &Path) -> usize {
    std::fs::read_to_string(top.join("runs"))
        .map(|text| text.lines().count())
        .unwrap_or(0)
}

#[test]
fn a_second_checkout_with_the_same_inputs_puts_the_kept_outputs_in_place_and_runs_nothing() {
    let scratch = Scratch::new("step-store-reuse");
    let root = scratch.dir.join("store");
    let (one, two) = (scratch.dir.join("one"), scratch.dir.join("two"));
    let (stored, command) = checkout(&one);
    checkout(&two);
    assert_eq!(
        run(&root, &one, "bridge", &stored, &command, Lock::Take).unwrap(),
        0
    );
    assert_eq!(runs(&one), 1);
    std::fs::create_dir_all(two.join("gen")).unwrap();
    std::fs::write(two.join("gen/Stale.kt"), "old").unwrap();
    assert_eq!(
        run(&root, &two, "bridge", &stored, &command, Lock::Take).unwrap(),
        0
    );
    assert_eq!(runs(&two), 0, "the second checkout ran nothing");
    assert_eq!(std::fs::read_to_string(two.join("out/lib")).unwrap(), "one");
    assert!(two.join("gen/A.kt").is_file() && two.join("gen/B.kt").is_file());
    assert!(
        !two.join("gen/Stale.kt").exists(),
        "a match the kept outputs lack is deleted"
    );
}

#[test]
fn a_change_to_an_input_makes_a_new_key_and_the_step_runs() {
    let scratch = Scratch::new("step-store-new-key");
    let root = scratch.dir.join("store");
    let top = scratch.dir.join("one");
    let (stored, command) = checkout(&top);
    let first = key(&top, "bridge", &stored, &command).unwrap();
    run(&root, &top, "bridge", &stored, &command, Lock::Take).unwrap();
    std::fs::write(top.join("src/a.rs"), "two").unwrap();
    git(&top, &["commit", "-q", "-am", "Change"]);
    let second = key(&top, "bridge", &stored, &command).unwrap();
    assert_ne!(first, second);
    run(&root, &top, "bridge", &stored, &command, Lock::Take).unwrap();
    assert_eq!(runs(&top), 2);
    assert_eq!(std::fs::read_to_string(top.join("out/lib")).unwrap(), "two");
}

#[test]
fn an_input_that_differs_from_head_runs_the_step_and_keeps_nothing() {
    let scratch = Scratch::new("step-store-dirty");
    let root = scratch.dir.join("store");
    let top = scratch.dir.join("one");
    let (stored, command) = checkout(&top);
    std::fs::write(top.join("src/a.rs"), "edited").unwrap();
    assert!(matches!(
        key(&top, "bridge", &stored, &command).unwrap(),
        Key::Changed(_)
    ));
    run(&root, &top, "bridge", &stored, &command, Lock::Take).unwrap();
    assert_eq!(runs(&top), 1);
    assert!(!root.join("bridge").exists(), "nothing is kept");
}

#[test]
fn a_failed_step_keeps_nothing_and_ends_with_its_code() {
    let scratch = Scratch::new("step-store-failed");
    let root = scratch.dir.join("store");
    let top = scratch.dir.join("one");
    let (stored, _) = checkout(&top);
    let command = vec!["sh".to_string(), "-c".to_string(), "exit 3".to_string()];
    assert_eq!(
        run(&root, &top, "bridge", &stored, &command, Lock::Take).unwrap(),
        3
    );
    assert!(!root.join("bridge").exists());
}

#[test]
fn a_dependency_file_that_names_a_tracked_file_outside_the_inputs_fails_the_step() {
    let scratch = Scratch::new("step-store-deps");
    let root = scratch.dir.join("store");
    let top = scratch.dir.join("one");
    let (mut stored, command) = checkout(&top);
    std::fs::write(top.join("extra.toml"), "x").unwrap();
    git(&top, &["add", "extra.toml"]);
    git(&top, &["commit", "-q", "-m", "Extra"]);
    std::fs::create_dir_all(top.join("out")).unwrap();
    std::fs::write(
        top.join("out/lib.d"),
        format!(
            "{top}/out/lib: {top}/src/a.rs {top}/extra.toml \\\n {top}/out/generated.rs {top}/dist/lib/x.h /elsewhere/x.rs\n",
            top = top.display()
        ),
    )
    .unwrap();
    std::fs::create_dir_all(scratch.dir.join("dist-release/lib")).unwrap();
    std::os::unix::fs::symlink(scratch.dir.join("dist-release"), top.join("dist")).unwrap();
    stored.deps = vec!["out/lib.d".into()];
    let error = run(&root, &top, "bridge", &stored, &command, Lock::Take)
        .unwrap_err()
        .text();
    assert!(error.contains("extra.toml"), "{error}");
    stored.inputs.push("extra.toml".into());
    assert_eq!(
        run(&root, &top, "bridge", &stored, &command, Lock::Take).unwrap(),
        0
    );
}

#[test]
fn the_dependency_file_parser_reads_every_prerequisite() {
    assert_eq!(
        dep_paths("/t/a.so: /s/a.rs /s/b\\ c.rs \\\n /s/d.rs\n\n/s/a.rs:\n"),
        ["/s/a.rs", "/s/b c.rs", "/s/d.rs"]
    );
}

#[test]
fn a_pathspec_covers_its_files_and_the_files_of_its_folders() {
    assert!(covers("bae-*", "bae-bridge/src/lib.rs"));
    assert!(covers("Cargo.toml", "Cargo.toml"));
    assert!(covers("scripts/", "scripts/cargo.sh"));
    assert!(!covers("scripts", "scripts-old/a"));
    assert!(!covers("bae-*", "coven/src/lib.rs"));
}

#[test]
fn a_stored_line_names_inputs_outputs_env_or_deps() {
    let mut stored = Stored::default();
    stored.add("inputs", vec!["src".into()]).unwrap();
    assert_eq!(stored.lacks(), Some("outputs"));
    stored.add("outputs", vec!["out".into()]).unwrap();
    assert_eq!(stored.lacks(), None);
    assert!(stored.add("files", vec!["x".into()]).is_err());
    assert!(stored.add("env", vec![]).is_err());
    let wrapped = stored.wrap("bridge", &["./make.sh".to_string()]);
    assert_eq!(wrapped[..3], ["builds", COMMAND, "bridge"]);
    assert_eq!(wrapped[4..], ["--", "./make.sh"]);
}

#[test]
fn keeping_a_key_past_the_cap_deletes_the_least_recently_used_key_first() {
    let scratch = Scratch::new("step-store-cap");
    let root = scratch.dir.join("store");
    let top = scratch.dir.join("one");
    let (stored, command) = checkout(&top);
    let first = key(&top, "bridge", &stored, &command).unwrap();
    run_capped(&root, 20, &top, "bridge", &stored, &command, Lock::Take).unwrap();
    std::fs::write(top.join("src/a.rs"), "two").unwrap();
    git(&top, &["commit", "-q", "-am", "Two"]);
    let second = key(&top, "bridge", &stored, &command).unwrap();
    run_capped(&root, 20, &top, "bridge", &stored, &command, Lock::Take).unwrap();
    let (Key::Of(first), Key::Of(second)) = (first, second) else {
        panic!("the inputs match HEAD");
    };
    assert!(
        !root.join("bridge").join(first).exists(),
        "the older key stayed past the cap"
    );
    assert!(root.join("bridge").join(second).join(USED).is_file());
}

#[test]
fn the_store_cap_is_above_16_gib_and_keeps_a_key_under_it() {
    const { assert!(CAP_KIB > 16 * 1024 * 1024) };
    let scratch = Scratch::new("step-store-new-cap");
    let root = scratch.dir.join("store");
    let top = scratch.dir.join("one");
    let (stored, command) = checkout(&top);
    let first = key(&top, "bridge", &stored, &command).unwrap();
    run_capped(
        &root,
        CAP_KIB,
        &top,
        "bridge",
        &stored,
        &command,
        Lock::Take,
    )
    .unwrap();
    std::fs::write(top.join("src/a.rs"), "two").unwrap();
    git(&top, &["commit", "-q", "-am", "Two"]);
    run_capped(
        &root,
        CAP_KIB,
        &top,
        "bridge",
        &stored,
        &command,
        Lock::Take,
    )
    .unwrap();
    let Key::Of(first) = first else {
        panic!("the inputs match HEAD");
    };
    assert!(
        root.join("bridge").join(first).exists(),
        "the older key went although the store is far under its cap"
    );
}

#[test]
fn an_output_that_is_a_link_keeps_and_fills_the_folder_it_points_at() {
    let scratch = Scratch::new("step-store-link");
    let root = scratch.dir.join("store");
    let (one, two) = (scratch.dir.join("one"), scratch.dir.join("two"));
    let (mut stored, command) = checkout(&one);
    checkout(&two);
    stored.outputs = vec!["out".into()];
    for (top, volume) in [(&one, "volume-one"), (&two, "volume-two")] {
        std::fs::create_dir_all(scratch.dir.join(volume)).unwrap();
        std::os::unix::fs::symlink(scratch.dir.join(volume), top.join("out")).unwrap();
    }
    run(&root, &one, "bridge", &stored, &command, Lock::Take).unwrap();
    run(&root, &two, "bridge", &stored, &command, Lock::Take).unwrap();
    assert_eq!(runs(&two), 0);
    assert!(two.join("out").is_symlink(), "the link stays");
    assert_eq!(
        std::fs::read_to_string(scratch.dir.join("volume-two/lib")).unwrap(),
        "one"
    );
}

#[test]
fn a_change_to_the_outputs_makes_a_new_key() {
    let scratch = Scratch::new("step-store-outputs-key");
    let top = scratch.dir.join("one");
    let (mut stored, command) = checkout(&top);
    let first = key(&top, "bridge", &stored, &command).unwrap();
    stored.outputs.push("gen/extra".into());
    assert_ne!(first, key(&top, "bridge", &stored, &command).unwrap());
}

#[test]
fn putting_outputs_in_place_makes_the_folder_of_a_link_above_them() {
    let scratch = Scratch::new("step-store-dangling");
    let root = scratch.dir.join("store");
    let (one, two) = (scratch.dir.join("one"), scratch.dir.join("two"));
    let (stored, command) = checkout(&one);
    checkout(&two);
    run(&root, &one, "bridge", &stored, &command, Lock::Take).unwrap();
    std::os::unix::fs::symlink(scratch.dir.join("emptied-volume/out"), two.join("out")).unwrap();
    run(&root, &two, "bridge", &stored, &command, Lock::Take).unwrap();
    assert_eq!(runs(&two), 0);
    assert_eq!(
        std::fs::read_to_string(scratch.dir.join("emptied-volume/out/lib")).unwrap(),
        "one"
    );
}

#[test]
fn an_output_file_that_is_a_link_is_replaced_and_its_target_left_alone() {
    let scratch = Scratch::new("step-store-file-link");
    let root = scratch.dir.join("store");
    let (one, two) = (scratch.dir.join("one"), scratch.dir.join("two"));
    let (stored, command) = checkout(&one);
    checkout(&two);
    run(&root, &one, "bridge", &stored, &command, Lock::Take).unwrap();
    let elsewhere = scratch.dir.join("persons-lib");
    std::fs::write(&elsewhere, "the person's").unwrap();
    std::fs::create_dir_all(two.join("out")).unwrap();
    std::os::unix::fs::symlink(&elsewhere, two.join("out/lib")).unwrap();
    run(&root, &two, "bridge", &stored, &command, Lock::Take).unwrap();
    assert_eq!(runs(&two), 0);
    assert!(!two.join("out/lib").is_symlink(), "the link is replaced");
    assert_eq!(std::fs::read_to_string(two.join("out/lib")).unwrap(), "one");
    assert_eq!(std::fs::read_to_string(&elsewhere).unwrap(), "the person's");
}

#[test]
fn a_look_puts_kept_outputs_in_place_and_wrapped_commands_unwrap() {
    let scratch = Scratch::new("step-store-look");
    let root = scratch.dir.join("store");
    let (one, two) = (scratch.dir.join("one"), scratch.dir.join("two"));
    let (stored, command) = checkout(&one);
    checkout(&two);
    let Look::Absent {
        key: Some(_),
        lock: Some(_),
    } = look(&root, &one, "bridge", &stored, &command, Lock::Take).unwrap()
    else {
        panic!("nothing is kept yet");
    };
    run(&root, &one, "bridge", &stored, &command, Lock::Take).unwrap();
    let Look::Reused(line) = look(&root, &two, "bridge", &stored, &command, Lock::Take).unwrap()
    else {
        panic!("the outputs are kept");
    };
    assert!(line.contains(REUSED));
    assert_eq!(runs(&two), 0);
    assert_eq!(std::fs::read_to_string(two.join("out/lib")).unwrap(), "one");
    let wrapped = stored.wrap("bridge", &command);
    assert_eq!(
        Stored::unwrap(&wrapped),
        Some(("bridge".to_string(), stored, command))
    );
    assert_eq!(Stored::unwrap(&["make".to_string()]), None);
}

#[test]
fn two_runs_of_one_key_at_once_run_the_command_once() {
    let scratch = Scratch::new("step-store-lock");
    let root = scratch.dir.join("store");
    let counter = scratch.dir.join("starts");
    let script = format!("echo start >> {}; sleep 1", counter.display());
    let (one, two) = (scratch.dir.join("one"), scratch.dir.join("two"));
    let (stored, command) = checkout_running(&one, &script);
    checkout_running(&two, &script);
    std::thread::scope(|scope| {
        for top in [&one, &two] {
            let (root, stored, command) = (&root, &stored, &command);
            scope.spawn(move || {
                assert_eq!(
                    run(root, top, "bridge", stored, command, Lock::Take).unwrap(),
                    0
                );
            });
        }
    });
    let starts = std::fs::read_to_string(&counter).unwrap();
    assert_eq!(starts.lines().count(), 1, "the command ran once");
    for top in [&one, &two] {
        assert_eq!(std::fs::read_to_string(top.join("out/lib")).unwrap(), "one");
    }
}

#[test]
fn a_command_that_the_caller_locked_takes_no_lock_of_its_own() {
    let scratch = Scratch::new("step-store-held");
    let root = scratch.dir.join("store");
    let top = scratch.dir.join("one");
    let (stored, command) = checkout(&top);
    let Look::Absent {
        lock: Some(_held), ..
    } = look(&root, &top, "bridge", &stored, &command, Lock::Take).unwrap()
    else {
        panic!("the look takes the lock");
    };
    // The caller holds the key's lock, as app_build does while the step runs.
    assert_eq!(
        run(&root, &top, "bridge", &stored, &command, Lock::Held).unwrap(),
        0
    );
    assert_eq!(runs(&top), 1);
    let wrapped = Stored::locked(&stored.wrap("bridge", &command));
    assert!(wrapped.contains(&"--locked".to_string()));
    assert_eq!(wrapped.last(), command.last());
}

/// Writes, under <files>, the outputs that `checkout`'s step makes, as the
/// archive from another Mac holds them.
fn made_elsewhere(files: &Path) -> Result<()> {
    std::fs::create_dir_all(files.join("out")).unwrap();
    std::fs::create_dir_all(files.join("gen")).unwrap();
    std::fs::write(files.join("out/lib"), "one").unwrap();
    std::fs::write(files.join("gen/A.kt"), "k\n").unwrap();
    std::fs::write(files.join("gen/B.kt"), "k\n").unwrap();
    Ok(())
}

#[test]
fn outputs_from_another_mac_are_put_in_place_by_their_bytes_and_kept() {
    use std::os::unix::fs::MetadataExt;
    let scratch = Scratch::new("step-store-receive");
    let root = scratch.dir.join("store");
    let (one, two) = (scratch.dir.join("one"), scratch.dir.join("two"));
    let (stored, command) = checkout(&one);
    checkout(&two);
    std::fs::create_dir_all(one.join("out")).unwrap();
    std::fs::create_dir_all(one.join("gen")).unwrap();
    std::fs::write(one.join("out/lib"), "one").unwrap();
    std::fs::write(one.join("gen/A.kt"), "old\n").unwrap();
    std::fs::write(one.join("gen/Stale.kt"), "old\n").unwrap();
    let before = std::fs::metadata(one.join("out/lib")).unwrap();
    let Key::Of(key) = key(&one, "bridge", &stored, &command).unwrap() else {
        panic!("the inputs are those of HEAD");
    };
    let changed = receive(&root, &one, "bridge", &stored, Some(&key), made_elsewhere).unwrap();
    assert_eq!(changed, 3, "A.kt and B.kt written, Stale.kt deleted");
    let after = std::fs::metadata(one.join("out/lib")).unwrap();
    assert_eq!(
        (after.ino(), after.mtime(), after.mtime_nsec()),
        (before.ino(), before.mtime(), before.mtime_nsec()),
        "a file with the same bytes keeps its inode and time"
    );
    assert_eq!(
        std::fs::read_to_string(one.join("gen/A.kt")).unwrap(),
        "k\n"
    );
    assert!(!one.join("gen/Stale.kt").exists());
    assert_eq!(runs(&one), 0, "the step ran nowhere here");
    run(&root, &two, "bridge", &stored, &command, Lock::Take).unwrap();
    assert_eq!(runs(&two), 0, "the store kept what came from the other Mac");
    assert_eq!(std::fs::read_to_string(two.join("out/lib")).unwrap(), "one");
    let wrapped = Stored::receiving(&stored.wrap("bridge", &command));
    assert!(wrapped.contains(&RECEIVE.to_string()));
    assert_eq!(wrapped.last(), command.last());
}

/// A file whose bytes match but whose mode differs is written again, so it
/// takes the kept output's mode.
#[test]
fn an_output_whose_mode_differs_is_written_again() {
    use std::os::unix::fs::PermissionsExt;
    let scratch = Scratch::new("step-store-mode");
    let (kept, top) = (scratch.dir.join("kept"), scratch.dir.join("top"));
    for at in [&kept, &top] {
        std::fs::create_dir_all(at.join("out")).unwrap();
        std::fs::write(at.join("out/tool"), "#!/bin/sh\n").unwrap();
    }
    std::fs::set_permissions(
        kept.join("out/tool"),
        std::fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    std::fs::set_permissions(top.join("out/tool"), std::fs::Permissions::from_mode(0o644)).unwrap();
    let changed = put_in_place(&kept, &top, &["out".to_string()]).unwrap();
    assert_eq!(changed, 1);
    let mode = std::fs::metadata(top.join("out/tool"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o755);
    assert_eq!(put_in_place(&kept, &top, &["out".to_string()]).unwrap(), 0);
}

#[test]
fn outputs_from_another_mac_with_no_key_are_put_in_place_and_not_kept() {
    let scratch = Scratch::new("step-store-receive-unkept");
    let root = scratch.dir.join("store");
    let top = scratch.dir.join("one");
    let (stored, _) = checkout(&top);
    receive(&root, &top, "bridge", &stored, None, made_elsewhere).unwrap();
    assert_eq!(std::fs::read_to_string(top.join("out/lib")).unwrap(), "one");
    assert!(
        capped_store::entries_in(&root.join("bridge"))
            .unwrap()
            .is_empty(),
        "nothing is kept"
    );
    assert!(
        capped_store::entries_in(&root)
            .unwrap()
            .iter()
            .all(|(name, _)| !name.starts_with(".staging")),
        "no staging folder is left"
    );
    let missing = receive(&root, &top, "bridge", &stored, None, |_| Ok(()))
        .unwrap_err()
        .text();
    assert!(missing.contains("out/lib"), "{missing}");
}
