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

/// A side checkout and the main checkout of a repo, as roots the daemon lists.
fn roots_of_a_repo() -> Vec<Root> {
    let main = PathBuf::from("/w/demo");
    let side = PathBuf::from("/w/demo-worktrees/side-1");
    let root = |top: &Path, git_dir: PathBuf| Root {
        path: PathBuf::from("/b").join(top.file_name().unwrap()),
        top: top.to_path_buf(),
        live: Some(crate::checkout::Checkout {
            top: top.to_path_buf(),
            main: main.clone(),
            git_dir,
        }),
    };
    vec![
        root(&main, main.join(".git")),
        root(&side, main.join(".git/worktrees/side-1")),
    ]
}

fn marked(paths: &[&str]) -> Dirty {
    let paths: Vec<PathBuf> = paths.iter().map(PathBuf::from).collect();
    let mut dirty = Dirty::default();
    dirty.mark_changed(&roots_of_a_repo(), &paths);
    dirty
}

fn tops(tops: &[&str]) -> HashSet<PathBuf> {
    tops.iter().map(PathBuf::from).collect()
}

/// A change in a repo's refs marks the branch and commits of each of its
/// checkouts and neither their files nor their git.
#[test]
fn a_ref_change_marks_the_refs_of_each_checkout_and_no_files() {
    let dirty = marked(&["/w/demo/.git/refs/remotes/origin"]);
    assert_eq!(dirty.refs, tops(&["/w/demo", "/w/demo-worktrees/side-1"]));
    assert!(dirty.git.is_empty() && dirty.tree.is_empty());
    let folder = marked(&["/w/demo/.git"]);
    assert_eq!(folder.refs, dirty.refs);
    assert!(folder.git.is_empty() && folder.tree.is_empty());
}

/// A change in the common git dir's logs, objects or other worktrees' git
/// dirs changes no fact of a checkout.
macro_rules! marks_nothing {
    ($($name:ident: $path:expr,)*) => {$(
        #[test]
        fn $name() {
            assert!(!marked(&[$path]).any());
        }
    )*};
}

marks_nothing! {
    a_change_in_the_logs_of_a_ref_marks_nothing: "/w/demo/.git/logs/refs/heads",
    a_change_in_the_logs_marks_nothing: "/w/demo/.git/logs",
    a_change_in_the_objects_marks_nothing: "/w/demo/.git/objects/ab",
    a_change_in_the_worktrees_folder_marks_nothing: "/w/demo/.git/worktrees",
    a_change_in_another_worktrees_git_dir_marks_nothing: "/w/demo/.git/worktrees/side-2",
}

/// A change in a worktree's files marks that worktree's files alone, and a
/// change in its own git dir marks its git.
#[test]
fn a_file_change_marks_one_worktrees_files_and_its_git_dir_marks_its_git() {
    let edited = marked(&["/w/demo-worktrees/side-1/src"]);
    assert_eq!(edited.tree, tops(&["/w/demo-worktrees/side-1"]));
    assert!(edited.git.is_empty() && edited.refs.is_empty());
    let own = marked(&["/w/demo/.git/worktrees/side-1"]);
    assert_eq!(own.git, tops(&["/w/demo-worktrees/side-1"]));
    assert!(own.refs.is_empty() && own.tree.is_empty());
}
