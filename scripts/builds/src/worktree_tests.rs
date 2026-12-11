use super::*;
use crate::claim::cmd_release;
use crate::testing::{Scratch, git, repo};

fn refusal(result: Result<()>) -> String {
    match result {
        Err(Fail::Message(message)) => message,
        other => panic!("expected a refusal, got {other:?}"),
    }
}

#[test]
fn new_claims_a_worktree_and_retire_removes_it() {
    let scratch = Scratch::new("worktree");
    let tool = scratch.tool(0);
    let main = scratch.dir.join("demo");
    repo(&main);
    let origin = scratch.dir.join("origin.git");
    git(
        &scratch.dir,
        &["init", "-q", "--bare", &origin.display().to_string()],
    );
    git(
        &main,
        &["remote", "add", "origin", &origin.display().to_string()],
    );
    git(&main, &["push", "-q", "origin", "main"]);
    cmd_new(
        &tool,
        &crate::args::Args::of(
            crate::command::Command::New,
            &[main.display().to_string(), "--for".into(), "agent A".into()],
        )
        .unwrap(),
    )
    .unwrap();
    let side = scratch.dir.join("demo-worktrees/side-1");
    let checkout = Checkout::find(&side.display().to_string()).unwrap();
    assert_eq!(
        Claim::read(&checkout.claim_file()).unwrap().unwrap().who,
        "agent A"
    );

    let side_arg = side.display().to_string();
    assert!(
        refusal(cmd_retire(
            &tool,
            &crate::args::Args::of(
                crate::command::Command::Retire,
                std::slice::from_ref(&side_arg)
            )
            .unwrap()
        ))
        .contains("is claimed by agent A since")
    );
    cmd_release(
        &scratch.places(),
        &crate::args::Args::of(
            crate::command::Command::Release,
            std::slice::from_ref(&side_arg),
        )
        .unwrap(),
    )
    .unwrap();
    std::fs::write(side.join("stray"), "x").unwrap();
    assert!(
        refusal(cmd_retire(
            &tool,
            &crate::args::Args::of(
                crate::command::Command::Retire,
                std::slice::from_ref(&side_arg)
            )
            .unwrap()
        ))
        .contains("1 file not committed: stray")
    );
    std::fs::remove_file(side.join("stray")).unwrap();
    cmd_retire(
        &tool,
        &crate::args::Args::of(
            crate::command::Command::Retire,
            std::slice::from_ref(&side_arg),
        )
        .unwrap(),
    )
    .unwrap();
    assert!(!side.exists());
    assert!(
        refusal(cmd_retire(
            &tool,
            &crate::args::Args::of(
                crate::command::Command::Retire,
                &[main.display().to_string()]
            )
            .unwrap()
        ))
        .contains("only side worktrees retire")
    );
}

#[test]
fn new_and_claim_record_the_project_and_release_forgets_it() {
    use crate::lists::fixtures::make_store;
    let scratch = Scratch::new("worktree-project");
    let tool = scratch.tool(0);
    let main = scratch.dir.join("demo");
    repo(&main);
    let origin = scratch.dir.join("origin.git");
    git(
        &scratch.dir,
        &["init", "-q", "--bare", &origin.display().to_string()],
    );
    git(
        &main,
        &["remote", "add", "origin", &origin.display().to_string()],
    );
    git(&main, &["push", "-q", "origin", "main"]);
    make_store(&tool.places, &["demo"]);
    // A project that holds no repo of this worktree is refused before anything is made.
    assert!(
        refusal(cmd_new(
            &tool,
            &crate::args::Args::of(
                crate::command::Command::New,
                &[
                    main.display().to_string(),
                    "--for".into(),
                    "agent A".into(),
                    "--project".into(),
                    "nope".into(),
                ]
            )
            .unwrap(),
        ))
        .contains("project nope holds no repo demo")
    );
    assert!(!scratch.dir.join("demo-worktrees").exists());

    cmd_new(
        &tool,
        &crate::args::Args::of(
            crate::command::Command::New,
            &[
                main.display().to_string(),
                "--for".into(),
                "agent A".into(),
                "--project".into(),
                "demo".into(),
            ],
        )
        .unwrap(),
    )
    .unwrap();
    let side = scratch.dir.join("demo-worktrees/side-1");
    let checkout = Checkout::find(&side.display().to_string()).unwrap();
    assert_eq!(
        std::fs::read_to_string(checkout.project_file()).unwrap(),
        "demo\n"
    );
    // Claiming again without --project keeps it; with a project that holds no repo here, refuses.
    let arg = side.display().to_string();
    crate::claim::cmd_claim(
        &tool.places,
        &crate::args::Args::of(
            crate::command::Command::Claim,
            &[arg.clone(), "agent A".into()],
        )
        .unwrap(),
        tool.now,
    )
    .unwrap();
    assert!(checkout.project_file().is_file());
    assert!(
        refusal(crate::claim::cmd_claim(
            &tool.places,
            &crate::args::Args::of(
                crate::command::Command::Claim,
                &[
                    arg.clone(),
                    "agent A".into(),
                    "--project".into(),
                    "other".into()
                ]
            )
            .unwrap(),
            tool.now,
        ))
        .contains("holds no repo demo")
    );
    cmd_release(
        &tool.places,
        &crate::args::Args::of(crate::command::Command::Release, std::slice::from_ref(&arg))
            .unwrap(),
    )
    .unwrap();
    assert!(!checkout.project_file().exists());
    assert!(!checkout.claim_file().exists());
    // The next worktree handed out without --project has none.
    cmd_new(
        &tool,
        &crate::args::Args::of(crate::command::Command::New, &[main.display().to_string()])
            .unwrap(),
    )
    .unwrap();
    assert!(!checkout.project_file().exists());
}

#[test]
fn a_repo_two_projects_hold_gets_no_worktree_or_claim_without_a_project() {
    use crate::lists::fixtures::{NOON, make_store, stamp};
    use crate::lists::project::NewProject;
    use crate::lists::store::Store;
    let scratch = Scratch::new("worktree-two-projects");
    let tool = scratch.tool(0);
    let main = scratch.dir.join("demo");
    repo(&main);
    let origin = scratch.dir.join("origin.git");
    git(
        &scratch.dir,
        &["init", "-q", "--bare", &origin.display().to_string()],
    );
    git(
        &main,
        &["remote", "add", "origin", &origin.display().to_string()],
    );
    git(&main, &["push", "-q", "origin", "main"]);
    make_store(&tool.places, &["demo"]);
    Store::named(&tool.places, "second")
        .unwrap()
        .create(
            &NewProject {
                name: "second".into(),
                canvas: false,
                repos: vec!["demo".into()],
                places: Default::default(),
                sources: Default::default(),
                specs: Default::default(),
            },
            &stamp(NOON),
            "lists init second",
        )
        .unwrap();
    let main_arg = main.display().to_string();
    // Without --project, new refuses before it makes or claims anything.
    assert!(
        refusal(cmd_new(
            &tool,
            &crate::args::Args::of(
                crate::command::Command::New,
                &[main_arg.clone(), "--for".into(), "agent A".into()]
            )
            .unwrap()
        ))
        .contains("repo demo is in two projects (demo, second); name the project")
    );
    assert!(!scratch.dir.join("demo-worktrees").exists());

    // With it, the worktree is claimed for that project and released again.
    cmd_new(
        &tool,
        &crate::args::Args::of(
            crate::command::Command::New,
            &[
                main_arg.clone(),
                "--for".into(),
                "agent A".into(),
                "--project".into(),
                "second".into(),
            ],
        )
        .unwrap(),
    )
    .unwrap();
    let arg = scratch
        .dir
        .join("demo-worktrees/side-1")
        .display()
        .to_string();
    let checkout = Checkout::find(&arg).unwrap();
    // Claiming it again without --project keeps the project it has.
    crate::claim::cmd_claim(
        &tool.places,
        &crate::args::Args::of(
            crate::command::Command::Claim,
            &[arg.clone(), "agent A".into()],
        )
        .unwrap(),
        tool.now,
    )
    .unwrap();
    cmd_release(
        &tool.places,
        &crate::args::Args::of(crate::command::Command::Release, std::slice::from_ref(&arg))
            .unwrap(),
    )
    .unwrap();
    assert!(!checkout.project_file().exists());

    // A fresh claim of the released worktree must name the project too.
    assert!(
        refusal(crate::claim::cmd_claim(
            &tool.places,
            &crate::args::Args::of(
                crate::command::Command::Claim,
                &[arg.clone(), "agent B".into()]
            )
            .unwrap(),
            tool.now,
        ))
        .contains("repo demo is in two projects")
    );
    assert!(!checkout.claim_file().exists());
}

/// A repo `demo` under <scratch> with an origin that holds no hook yet.
fn demo_with_origin(scratch: &Scratch) -> std::path::PathBuf {
    let main = scratch.dir.join("demo");
    repo(&main);
    let origin = scratch.dir.join("origin.git");
    git(
        &scratch.dir,
        &["init", "-q", "--bare", &origin.display().to_string()],
    );
    git(
        &main,
        &["remote", "add", "origin", &origin.display().to_string()],
    );
    git(&main, &["push", "-q", "origin", "main"]);
    main
}

/// Commits a post-checkout hook that fails, which runs after `new` has made
/// and claimed a worktree, and pushes it to origin.
fn push_failing_hook(main: &Path) {
    let hook = main.join("scripts/hooks/post-checkout");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    crate::testing::executable(&hook, "#!/bin/sh\necho hook failed >&2\nexit 3\n");
    git(main, &["add", "scripts/hooks/post-checkout"]);
    git(main, &["commit", "-q", "-m", "Add a failing hook"]);
    git(main, &["push", "-q", "origin", "main"]);
}

#[test]
fn new_that_fails_after_adding_a_worktree_removes_the_worktree_and_its_branch() {
    let scratch = Scratch::new("worktree-new-undo-add");
    let tool = scratch.tool(0);
    let main = demo_with_origin(&scratch);
    push_failing_hook(&main);

    let error = refusal(cmd_new(
        &tool,
        &crate::args::Args::of(
            crate::command::Command::New,
            &[
                main.display().to_string(),
                "-b".into(),
                "work".into(),
                "--for".into(),
                "agent A".into(),
            ],
        )
        .unwrap(),
    ));
    assert!(error.contains("post-checkout"), "{error}");
    assert!(!scratch.dir.join("demo-worktrees/side-1").exists());
    assert!(!crate::git::branch_exists(&main, "work").unwrap());
    assert!(!tool.places.root.join("demo/side-1").exists());
    assert!(
        !crate::testing::git_out(&main, &["worktree", "list"]).contains("side-1"),
        "git still lists the worktree"
    );
}

#[test]
fn new_that_fails_in_a_free_worktree_leaves_it_unclaimed_and_without_the_new_branch() {
    let scratch = Scratch::new("worktree-new-undo-reuse");
    let tool = scratch.tool(0);
    let main = demo_with_origin(&scratch);
    let arg = main.display().to_string();
    cmd_new(
        &tool,
        &crate::args::Args::of(
            crate::command::Command::New,
            &[arg.clone(), "--for".into(), "agent A".into()],
        )
        .unwrap(),
    )
    .unwrap();
    let side = scratch.dir.join("demo-worktrees/side-1");
    cmd_release(
        &scratch.places(),
        &crate::args::Args::of(
            crate::command::Command::Release,
            &[side.display().to_string()],
        )
        .unwrap(),
    )
    .unwrap();
    push_failing_hook(&main);
    // New branches start at origin/main, which carries the hook.

    let error = refusal(cmd_new(
        &tool,
        &crate::args::Args::of(
            crate::command::Command::New,
            &[
                arg,
                "-b".into(),
                "work".into(),
                "--for".into(),
                "agent B".into(),
            ],
        )
        .unwrap(),
    ));
    assert!(error.contains("post-checkout"), "{error}");
    let checkout = Checkout::find(&side.display().to_string()).unwrap();
    assert!(Claim::read(&checkout.claim_file()).unwrap().is_none());
    assert!(!crate::git::branch_exists(&main, "work").unwrap());
    assert_eq!(
        crate::testing::git_out(&side, &["rev-parse", "--abbrev-ref", "HEAD"]),
        "HEAD",
        "the worktree is not detached"
    );
}

/// git lists a worktree whose folder is gone until someone prunes it, and
/// refuses to add a worktree at its path. `builds new` reads past such an
/// entry to a free worktree, and takes the next name when it adds one.
#[test]
fn new_hands_out_a_worktree_past_entries_whose_folders_are_gone() {
    let scratch = Scratch::new("worktree-gone-entries");
    let tool = scratch.tool(0);
    let main = demo_with_origin(&scratch);
    let parent = scratch.dir.join("demo-worktrees");
    // The last is under main, whose `.git` is above it.
    let gone = [
        scratch.dir.join("spike"),
        parent.join("side-1"),
        main.join(".claude/worktrees/one"),
    ];
    for top in &gone {
        let top_arg = top.display().to_string();
        git(&main, &["worktree", "add", "-q", "--detach", &top_arg]);
    }
    for top in &gone {
        std::fs::remove_dir_all(top).unwrap();
    }
    let free = parent.join("side-3");
    let free_arg = free.display().to_string();
    git(&main, &["worktree", "add", "-q", "--detach", &free_arg]);
    let new = |who: &str| {
        let args = [main.display().to_string(), "--for".into(), who.into()];
        let args = crate::args::Args::of(crate::command::Command::New, &args).unwrap();
        cmd_new(&tool, &args).unwrap();
    };
    new("agent A");
    let checkout = Checkout::find(&free_arg).unwrap();
    assert_eq!(
        Claim::read(&checkout.claim_file()).unwrap().unwrap().who,
        "agent A"
    );
    new("agent B");
    assert!(parent.join("side-2").is_dir());
}
