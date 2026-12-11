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
    crate::testing::list_repo(&tool.places, &scratch.dir.join("demo"));
    let checkouts = tool.checkouts().unwrap();
    let unread = claimed_of(&checkouts, &HashMap::new(), &[])
        .err()
        .expect("an unread worktree fails")
        .text();
    assert!(
        unread.starts_with("health could not read the claims: the daemon has not read "),
        "{unread}"
    );
    let side = checkouts
        .iter()
        .find(|checkout| checkout.is_side())
        .expect("a side worktree");
    let facts = HashMap::from([(
        side.top.clone(),
        Facts {
            git: Some(SideGit::Side(Err("a test".to_string()))),
            ..Facts::default()
        },
    )]);
    // The judgment adds the places that the last reading of the processes
    // predates, so a worktree made since is judged, not failed.
    let places = with_places_of(Vec::new(), places_of(&tool.places, &checkouts).unwrap());
    assert!(claimed_of(&checkouts, &facts, &places).unwrap().len() == 1);
    let placeless = claimed_of(&checkouts, &facts, &[])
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
    crate::testing::list_repo(&tool.places, &scratch.dir.join("demo"));
    let checkouts = tool.checkouts().unwrap();
    assert_eq!(checkouts.len(), 3, "main, side-1 and {}", job.display());
    let facts: HashMap<PathBuf, Facts> = checkouts
        .iter()
        .filter(|checkout| !checkout.is_main())
        .map(|checkout| {
            let facts = Facts {
                git: Some(SideGit::Side(Err("a test".to_string()))),
                ..Facts::default()
            };
            (checkout.top.clone(), facts)
        })
        .collect();
    let places = places_of(&tool.places, &checkouts).unwrap();
    let unclaimed = unclaimed_of(&checkouts, &facts, &places, &Ok(Vec::new())).unwrap();
    let tops: Vec<PathBuf> = unclaimed
        .iter()
        .map(|unclaimed| places[unclaimed.place].top.clone())
        .collect();
    assert_eq!(tops, [side.top]);
}

/// A side checkout and the main checkout of a repo, as the daemon lists them.
fn checkouts_of_a_repo() -> Vec<Checkout> {
    let main = PathBuf::from("/w/demo");
    let side = PathBuf::from("/w/demo-worktrees/side-1");
    let checkout = |top: &Path, git_dir: PathBuf| Checkout {
        top: top.to_path_buf(),
        main: main.clone(),
        git_dir,
    };
    vec![
        checkout(&main, main.join(".git")),
        checkout(&side, main.join(".git/worktrees/side-1")),
    ]
}

fn marked(paths: &[&str]) -> Dirty {
    let paths: Vec<PathBuf> = paths.iter().map(PathBuf::from).collect();
    let mut dirty = Dirty::default();
    dirty.mark_changed(&checkouts_of_a_repo(), &paths);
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
}

/// A change in the worktrees folder, or in the git dir of a worktree the daemon
/// does not list, marks the layout alone: a worktree was added or removed.
macro_rules! marks_the_layout {
    ($($name:ident: $path:expr,)*) => {$(
        #[test]
        fn $name() {
            let dirty = marked(&[$path]);
            assert!(dirty.layout);
            assert!(dirty.git.is_empty() && dirty.refs.is_empty() && dirty.tree.is_empty());
        }
    )*};
}

marks_the_layout! {
    a_change_in_the_worktrees_folder_marks_the_layout: "/w/demo/.git/worktrees",
    a_change_in_an_unlisted_worktrees_git_dir_marks_the_layout: "/w/demo/.git/worktrees/side-2",
}

/// A listed worktree's own git dir marks no layout.
#[test]
fn a_change_in_a_listed_worktrees_git_dir_marks_no_layout() {
    assert!(!marked(&["/w/demo/.git/worktrees/side-1"]).layout);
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

/// A worktree's facts with the build folder at <path>, of <size>.
fn folder(path: &str, size: FolderSize) -> Facts {
    Facts {
        build_folder: Some(BuildFolder {
            path: path.to_string(),
            size,
        }),
        ..Facts::default()
    }
}

fn size_of(facts: &HashMap<PathBuf, Facts>, top: &Path) -> Option<FolderSize> {
    facts[top]
        .build_folder
        .as_ref()
        .map(|folder| folder.size.clone())
}

#[test]
fn a_failed_measurement_replaces_the_earlier_size_with_why() {
    let top = PathBuf::from("/w/a");
    let mut facts = HashMap::from([(top.clone(), folder("/o/a", FolderSize::Kib(5)))]);
    let failed = FolderSize::Failed("reading /o/a/x: denied".to_string());
    record_size(&mut facts, Path::new("/o/a"), &failed);
    assert_eq!(size_of(&facts, &top), Some(failed));
}

/// A worktree whose output base is measured again keeps its last size until
/// the new one is known; a new or another output base has none yet, and each
/// is queued to be measured.
#[test]
fn an_output_base_measured_again_keeps_its_size_until_the_new_one_is_known() {
    let sized = [
        PathBuf::from("/w/a"),
        PathBuf::from("/w/b"),
        PathBuf::from("/w/c"),
    ];
    let mut facts = HashMap::from([
        (sized[0].clone(), folder("/o/a", FolderSize::Kib(5))),
        (sized[1].clone(), folder("/o/old", FolderSize::Kib(7))),
        (sized[2].clone(), folder("/o/gone", FolderSize::Kib(9))),
    ]);
    let outputs = HashMap::from([
        (sized[0].clone(), PathBuf::from("/o/a")),
        (sized[1].clone(), PathBuf::from("/o/b")),
    ]);
    let written = list_build_folders(&mut facts, sized.iter(), &outputs);
    assert_eq!(size_of(&facts, &sized[0]), Some(FolderSize::Kib(5)));
    assert_eq!(size_of(&facts, &sized[1]), Some(FolderSize::NotMeasured));
    assert_eq!(size_of(&facts, &sized[2]), None);
    assert_eq!(written, [PathBuf::from("/o/a"), PathBuf::from("/o/b")]);
}

/// Output bases are measured one at a time, first come first, and one that
/// waits already is not queued twice.
#[test]
fn the_queue_of_output_bases_gives_each_one_once_in_order() {
    let queue = Unmeasured::default();
    let path = |name: &str| PathBuf::from(name);
    queue.add([path("/o/b"), path("/o/a")]);
    queue.add([path("/o/b"), path("/o/c")]);
    assert_eq!(
        [queue.next(), queue.next(), queue.next()],
        [path("/o/b"), path("/o/a"), path("/o/c")]
    );
}
