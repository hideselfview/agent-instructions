use super::*;

/// The sessions a rules-review card judges from come from the last reading
/// of the processes, and a failed reading is an error, never an old list.
#[test]
fn the_last_sample_is_the_reading_or_its_error() {
    let mut state = State::default();
    assert!(state.last_sample().unwrap().is_none());
    state.page.sample_error = Some(Arc::new(crate::fail::Fail::Message("no ps".into())));
    let error = state
        .last_sample()
        .err()
        .expect("the reading failed")
        .text();
    assert!(error.contains("could not read processes: no ps"), "{error}");
}

/// A side worktree the daemon has not read yet, or that the last reading of
/// the processes has no place for, fails the judgment with one line, since
/// health would leave it out as a worktree with no claim.
#[test]
fn a_side_worktree_the_daemon_has_not_read_fails_the_judgment() {
    let scratch = crate::testing::Scratch::new("daemon-claims-whole");
    let (tool, _) = crate::testing::demo_with_a_side(&scratch);
    let roots = tool.roots().unwrap();
    let unread = claimed_of(&roots, &HashMap::new(), &[])
        .err()
        .expect("an unread worktree fails")
        .text();
    assert!(
        unread.starts_with("health could not read the claims: the daemon has not read "),
        "{unread}"
    );
    let side = roots
        .iter()
        .find(|root| root.live.as_ref().is_some_and(|live| live.is_side()))
        .expect("a side worktree");
    let facts = HashMap::from([(
        side.path.clone(),
        Facts {
            git: Some(SideGit::Side(Err("a test".to_string()))),
            ..Facts::default()
        },
    )]);
    // The judgment adds the places that the last reading of the processes
    // predates, so a worktree made since is judged, not failed.
    let places = with_places_of(Vec::new(), &roots);
    assert!(claimed_of(&roots, &facts, &places).unwrap().len() == 1);
    let placeless = claimed_of(&roots, &facts, &[])
        .err()
        .expect("a worktree with no place fails")
        .text();
    assert!(
        placeless.starts_with("health could not read the claims: the last reading"),
        "{placeless}"
    );
}

/// Work an agent left behind is in a side worktree with no claim, never in a
/// job worktree, such as the copy on this Mac of a host's app checkout that a
/// simulator step runs in, whose HEAD is the commit an app build builds.
#[test]
fn a_job_worktree_is_no_unclaimed_work() {
    let scratch = crate::testing::Scratch::new("daemon-unclaimed-job");
    let (tool, side) = crate::testing::demo_with_a_side(&scratch);
    let side = crate::checkout::Checkout::find(&side.display().to_string()).unwrap();
    std::fs::remove_file(side.claim_file()).unwrap();
    let job = scratch.dir.join("demo-worktrees/remote-m1-builds-ios-1");
    crate::testing::git(
        &scratch.dir.join("demo"),
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            &job.display().to_string(),
        ],
    );
    let job = crate::checkout::Checkout::find(&job.display().to_string()).unwrap();
    crate::setup::setup(&tool, &crate::testing::no_ssh(), &job).unwrap();
    let roots = tool.roots().unwrap();
    let facts: HashMap<PathBuf, Facts> = roots
        .iter()
        .filter(|root| root.live.as_ref().is_some_and(|live| !live.is_main()))
        .map(|root| {
            let facts = Facts {
                git: Some(SideGit::Side(Err("a test".to_string()))),
                ..Facts::default()
            };
            (root.path.clone(), facts)
        })
        .collect();
    let places = with_places_of(Vec::new(), &roots);
    let unclaimed = unclaimed_of(&roots, &facts, &places, &Ok(Vec::new())).unwrap();
    let tops: Vec<PathBuf> = unclaimed
        .iter()
        .map(|unclaimed| {
            let root = roots
                .iter()
                .find(|root| root.path == places[unclaimed.place].root)
                .unwrap();
            root.live.as_ref().unwrap().top.clone()
        })
        .collect();
    assert_eq!(tops, [side.top]);
}

/// A change in the repo's common git dir marks only the branch and commits of
/// each checkout: a ref update marks each checkout's refs and no checkout's
/// files or git, and FETCH_HEAD, ORIG_HEAD, logs and lock files mark nothing.
/// A file in one worktree marks that worktree's files alone.
#[test]
fn a_ref_change_marks_every_checkouts_refs_and_a_file_change_marks_one_tree() {
    let scratch = crate::testing::Scratch::new("daemon-dirty-marks");
    let (tool, side) = crate::testing::demo_with_a_side(&scratch);
    let roots = tool.roots().unwrap();
    let common = scratch.dir.join("demo/.git");
    let side_top = crate::checkout::Checkout::find(&side.display().to_string())
        .unwrap()
        .top;
    let marked = |paths: &[PathBuf]| {
        let mut dirty = Dirty::default();
        dirty.mark_changed(&roots, paths);
        dirty
    };

    let moved = marked(&[common.join("refs/remotes/origin/main")]);
    let both: HashSet<PathBuf> = [side_top.clone()].into();
    assert_eq!(moved.refs, both);
    assert!(moved.git.is_empty() && moved.tree.is_empty());
    assert_eq!(marked(&[common.join("packed-refs")]).refs, both);
    assert_eq!(marked(&[common.join("HEAD")]).refs, both);

    for quiet in [
        "FETCH_HEAD",
        "ORIG_HEAD",
        "logs/refs/heads/main",
        "logs/HEAD",
        "refs/heads/main.lock",
        "packed-refs.lock",
        "index.lock",
        "objects/ab/cdef",
    ] {
        assert!(
            !marked(&[common.join(quiet)]).any(),
            "{quiet} marks nothing"
        );
    }

    let edited = marked(&[side_top.join("src/file.rs")]);
    assert_eq!(edited.tree, HashSet::from([side_top.clone()]));
    assert!(edited.git.is_empty() && edited.refs.is_empty());

    let own = marked(&[side_top_git_dir(&roots, &side_top).join("index")]);
    assert_eq!(own.git, HashSet::from([side_top]));
    assert!(own.refs.is_empty() && own.tree.is_empty());
}

fn side_top_git_dir(roots: &[Root], top: &Path) -> PathBuf {
    roots
        .iter()
        .filter_map(|root| root.live.as_ref())
        .find(|checkout| checkout.top == top)
        .unwrap()
        .git_dir
        .clone()
}
