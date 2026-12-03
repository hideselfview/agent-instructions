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
    let tool = scratch.tool(0);
    let main = scratch.dir.join("demo");
    crate::testing::repo(&main, "target 1G\n");
    let origin = scratch.dir.join("origin.git").display().to_string();
    crate::testing::git(&scratch.dir, &["init", "-q", "--bare", &origin]);
    crate::testing::git(&main, &["remote", "add", "origin", &origin]);
    crate::testing::git(&main, &["push", "-q", "origin", "main"]);
    crate::worktree::cmd_new(
        &tool,
        &crate::testing::no_ssh(),
        &crate::args::Args::of(
            crate::command::Command::New,
            &[
                main.display().to_string(),
                "--for".to_string(),
                "agent".to_string(),
            ],
        )
        .unwrap(),
    )
    .unwrap();
    let roots = tool.roots().unwrap();
    let commits = crate::procs::GitCommits::default();
    let unread = claimed_of(&roots, &HashMap::new(), &[], &commits)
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
    let placeless = claimed_of(&roots, &facts, &[], &commits)
        .err()
        .expect("a worktree with no place fails")
        .text();
    assert!(
        placeless.starts_with("health could not read the claims: the last reading"),
        "{placeless}"
    );
}
