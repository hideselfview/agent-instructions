use super::*;

#[test]
fn a_base_lane_holds_cached_pictures_before_and_between_comparisons() {
    let scratch = Scratch::new("base-lane-picture-lock");
    let places = scratch.places();
    let held = held_in(&scratch);
    let top = places.home.join("dev/demo");
    shots_repo(&top);
    let checker = scratch.dir.join("checker");
    let config_text = format!(
        "step mac macos false\nshots mac {} shots run --select {{select}}\nshots-declared mac app/shots\n",
        checker.display()
    );
    std::fs::write(top.join(CONFIG), &config_text).unwrap();
    std::fs::write(top.join(".gitignore"), "shots/\n").unwrap();
    std::fs::write(
        top.join("app/shots/Shots.swift"),
        "let scenes = [\"mac.a.one\", \"mac.b.one\"]\n",
    )
    .unwrap();
    crate::testing::git(&top, &["add", CONFIG, ".gitignore", "app"]);
    crate::testing::git(&top, &["commit", "-qm", "Declare two shots"]);
    // The merge base is on origin/main, as every merge base is.
    crate::testing::git(&top, &["fetch", "-q", "origin"]);
    let base = resolve(&top, "HEAD").unwrap();
    crate::testing::git(&top, &["checkout", "-qb", "change"]);
    crate::testing::git(&top, &["commit", "--allow-empty", "-qm", "Branch change"]);
    let head = resolve(&top, "HEAD").unwrap();
    let config = parse_config(&config_text).unwrap();
    let tree = picture_tree(&top, &base, &config, Lane::MAC, ENVIRONMENT).unwrap();
    let marks = shots::CaptureMarks::of(&shots_cache::app_picture_tree(
        &places,
        "demo",
        Lane::MAC,
        &tree,
    ));
    let prefixes = ["mac.a.", "mac.b."].map(|prefix| shots::Prefix::parse(prefix).unwrap());
    marks.write(&prefixes, false).unwrap();
    let taken = marks.directory();

    // The checker counts scenes before each comparison takes the root lock.
    // At that point a competing process must still be unable to lock the tree.
    scratch.script(
        "checker",
        &format!(
            r#"set -e
case "$2" in
    scenes)
        python3 - {anchor} <<'PY'
import fcntl, os, sys

marks = os.open(sys.argv[1], os.O_RDONLY)
try:
    fcntl.flock(marks, fcntl.LOCK_EX | fcntl.LOCK_NB)
except BlockingIOError:
    pass
else:
    raise SystemExit("the lane lost its picture lock")
finally:
    os.close(marks)
PY
        echo 1 ;;
    run)
        case "$*" in *--no-capture*--base) ;; *) exit 2 ;; esac
        {report} ;;
    *) exit 2 ;;
esac"#,
            anchor = crate::host::sh_quote(&taken.display().to_string()),
            report = report_run(crate::shots_program::versions(
                boards::app_build::Platform::Mac
            ))
        ),
    );
    let programs = crate::testing::pinned_programs(&scratch.dir, &places.home);
    // The pinned `builds` runs each step under its `programs hold`.
    crate::testing::write_holding_builds(&programs.builds());
    let picks = prefixes
        .clone()
        .map(|prefix| Pick::Shots(Lane::MAC, prefix));
    let needs = ["macos".to_string()];
    scratch.stand_in_xcode();
    let ssh = scratch.ssh();
    let changed = crate::roots::Changed::default();
    let build = LaneBuild {
        places: &places,
        ssh: &ssh,
        changed: &changed,
        repo: "demo",
        lane: Lane::MAC,
        request: LaneRequest {
            of: BuildOf {
                purpose: crate::app_build_purpose::Purpose::Check,
                commit: &head,
                named: "change",
                project: None,
                host: None,
                person: false,
            },
            names: &needs,
            picks: &picks,
            reused_shots: &[],
            needs_only: true,
            fresh: false,
        },
        programs: &programs,
        source: top.clone(),
        config: parse_config(&config_text).unwrap(),
        windowed: Vec::new(),
        base: None,
    };
    let merge_base = MergeBase {
        commit: base,
        config,
        names: needs.to_vec(),
        prefixes: prefixes.to_vec(),
        windowed: Vec::new(),
    };
    // The build's tree is this Mac's job worktree of the repo, which
    // builds switches to the merge base.
    crate::testing::host_builds(&places.home, "exit 0");
    let mut site = Site::job_here(&places, &ssh, ("demo", &top), &head, &changed).unwrap();
    let mut timing = Timing::start();

    let (result, made) = build
        .ensure_base(
            &merge_base,
            ENVIRONMENT,
            &mut site,
            &held,
            &scratch.dir.join("built"),
            &mut timing,
        )
        .unwrap();
    assert_eq!(result, Ended::Finished);
    assert!(made.unbuilt.is_none(), "the merge base built");
    assert_eq!(
        made.built,
        prefixes
            .iter()
            .map(|prefix| (prefix.clone(), crate::shots_cache::MissCause::NoneSaved))
            .collect::<Vec<_>>(),
        "an empty cache says no run was saved"
    );
    assert_eq!(timing.steps.len(), 1);
    assert!(
        timing
            .steps
            .iter()
            .all(|step| step.at_merge_base == Some(true))
    );
    assert!(!crate::flock::is_held(taken).unwrap());
}
