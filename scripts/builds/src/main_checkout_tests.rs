use super::*;
use crate::testing::{Scratch, git_out};

fn identify(dir: &Path) {
    git_out(dir, &["config", "user.name", "t"]);
    git_out(dir, &["config", "user.email", "t@t"]);
    git_out(dir, &["config", "commit.gpgsign", "false"]);
}

fn commit_file(dir: &Path, name: &str, message: &str) {
    std::fs::write(dir.join(name), format!("{name}\n")).unwrap();
    git_out(dir, &["add", name]);
    git_out(dir, &["commit", "-q", "-m", message]);
}

fn words(text: &str) -> Vec<String> {
    text.split_whitespace().map(str::to_string).collect()
}

/// A repo's main checkout is `<home>/dev/<repo>`, listed once however many
/// projects hold the repo, and a repo with no such folder has none.
#[test]
fn main_checkouts_names_each_repo_folder_that_exists_once() {
    let scratch = Scratch::new("main-checkouts");
    std::fs::create_dir_all(scratch.dir.join("dev/a")).unwrap();
    std::fs::create_dir_all(scratch.dir.join("dev/b")).unwrap();
    let found = main_checkouts(&scratch.dir, ["b", "a", "b", "absent"].into_iter());
    assert_eq!(
        found,
        [scratch.dir.join("dev/a"), scratch.dir.join("dev/b")]
    );
}

/// A main checkout behind origin/main: the checkout, and the clone that lands
/// a commit on origin.
struct Behind {
    scratch: Scratch,
    tool: crate::tool::Tool,
    main: std::path::PathBuf,
}

fn behind(name: &str) -> Behind {
    let scratch = Scratch::new(name);
    let tool = scratch.tool(0);
    crate::lists::lists_words(&tool, &words("init demo --repos demo --by tester")).unwrap();
    let origin = scratch.dir.join("origin.git");
    git_out(
        &scratch.dir,
        &[
            "init",
            "-q",
            "--bare",
            "-b",
            "main",
            origin.to_str().unwrap(),
        ],
    );
    let main = tool.places.home.join("dev/demo");
    std::fs::create_dir_all(main.parent().unwrap()).unwrap();
    git_out(
        &scratch.dir,
        &[
            "clone",
            "-q",
            origin.to_str().unwrap(),
            main.to_str().unwrap(),
        ],
    );
    identify(&main);
    commit_file(&main, "base.txt", "base");
    git_out(&main, &["push", "-q", "origin", "HEAD:main"]);
    let other = scratch.dir.join("other");
    git_out(
        &scratch.dir,
        &[
            "clone",
            "-q",
            origin.to_str().unwrap(),
            other.to_str().unwrap(),
        ],
    );
    identify(&other);
    commit_file(&other, "landed.txt", "landed");
    git_out(&other, &["push", "-q", "origin", "HEAD:main"]);
    git_out(&main, &["fetch", "-q", "origin"]);
    Behind {
        scratch,
        tool,
        main,
    }
}

fn open_questions(tool: &crate::tool::Tool) -> Vec<crate::lists::question::Question> {
    crate::lists::store::Store::named(&tool.places, "demo")
        .unwrap()
        .load()
        .unwrap()
        .questions
}

/// A clean main checkout, on main or on another branch, goes to origin/main.
#[test]
fn bring_forward_moves_a_clean_main_checkout_even_from_another_branch() {
    let b = behind("bring-forward-clean");
    assert!(matches!(bring_forward(&b.main), Ok(Forward::Moved(_))));
    assert!(b.main.join("landed.txt").is_file());
    assert_eq!(bring_forward(&b.main), Ok(Forward::Current));

    let b = behind("bring-forward-branch");
    git_out(&b.main, &["checkout", "-q", "-b", "other"]);
    assert!(matches!(bring_forward(&b.main), Ok(Forward::Moved(_))));
    assert_eq!(git_out(&b.main, &["branch", "--show-current"]), "main");
    assert!(b.main.join("landed.txt").is_file());
}

/// The person's edits that do not meet the landed files stay, and the
/// fast-forward still happens.
#[test]
fn bring_forward_keeps_edits_that_do_not_stop_the_fast_forward() {
    let b = behind("bring-forward-edits");
    std::fs::write(b.main.join("base.txt"), "mine\n").unwrap();
    assert!(matches!(bring_forward(&b.main), Ok(Forward::Moved(_))));
    assert_eq!(
        std::fs::read_to_string(b.main.join("base.txt")).unwrap(),
        "mine\n"
    );
}

/// Commits of the person's, edits the landed files overwrite, and a branch
/// with edits stop it, with the cause.
#[test]
fn bring_forward_leaves_the_persons_own_work_and_says_what_it_is() {
    let b = behind("bring-forward-person");
    std::fs::write(b.main.join("landed.txt"), "mine\n").unwrap();
    git_out(&b.main, &["add", "-N", "landed.txt"]);
    let Ok(Forward::Person(cause)) = bring_forward(&b.main) else {
        panic!("edits that the fast-forward would overwrite are the person's");
    };
    assert!(cause.contains("stop git from fast-forwarding"), "{cause}");
    git_out(&b.main, &["rm", "-q", "--cached", "landed.txt"]);
    std::fs::remove_file(b.main.join("landed.txt")).unwrap();

    git_out(&b.main, &["checkout", "-q", "-b", "other"]);
    std::fs::write(b.main.join("base.txt"), "mine\n").unwrap();
    let Ok(Forward::Person(cause)) = bring_forward(&b.main) else {
        panic!("a branch with edits is the person's");
    };
    assert!(
        cause.contains("is on branch other, not main and has uncommitted edits"),
        "{cause}"
    );
    assert_eq!(git_out(&b.main, &["branch", "--show-current"]), "other");

    let b = behind("bring-forward-commit");
    commit_file(&b.main, "local.txt", "the person's commit");
    let Ok(Forward::Person(cause)) = bring_forward(&b.main) else {
        panic!("the person's commit is the person's");
    };
    assert_eq!(cause, "has 1 commit on main that origin/main lacks");
}

/// Settling a checkout with the person's commit puts one your-step question
/// on the stack, however often it runs, and moves a clean checkout.
#[test]
fn settle_asks_the_person_once_and_moves_what_it_can() {
    let b = behind("settle-person");
    commit_file(&b.main, "local.txt", "the person's commit");
    let stamp = crate::lists::Stamp {
        at: 1,
        by: "fix".to_string(),
    };
    let lines = settle(&b.tool.places, Some("demo"), &b.main, Some(&stamp)).lines;
    assert!(
        lines.len() == 1 && lines[0].contains("asked the person on the stack"),
        "{lines:?}"
    );
    let again = settle(&b.tool.places, Some("demo"), &b.main, Some(&stamp)).lines;
    assert!(again[0].contains("already on the stack"), "{again:?}");
    let asked = open_questions(&b.tool);
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert_eq!(
        asked[0].kind,
        crate::lists::question::QuestionKind::YourStep
    );
    assert!(asked[0].title.contains(&b.main.display().to_string()));
    assert!(asked[0].details.contains("has 1 commit on main"));

    let clean = behind("settle-clean");
    let lines = settle(&clean.tool.places, Some("demo"), &clean.main, Some(&stamp)).lines;
    assert!(
        lines[0].contains("fast-forwarded the main checkout"),
        "{lines:?}"
    );
    assert!(open_questions(&clean.tool).is_empty());
    let _ = &clean.scratch;
}

/// `builds main sync` and health's fix pass move a clean main checkout of a
/// project's repo.
#[test]
fn main_sync_and_the_fixes_pass_fast_forward_a_clean_main_checkout() {
    let b = behind("main-sync");
    let args = crate::args::Args::of(
        crate::command::Command::Main(crate::command::main_sync::Sync),
        &words("--project demo --by tester"),
    )
    .unwrap();
    cmd_sync(&b.tool, &args, &b.scratch.dir).unwrap();
    assert!(b.main.join("landed.txt").is_file());

    let h = behind("health-fix");
    let lines = crate::fixes::forward_main_checkouts(&h.tool).unwrap();
    assert!(
        lines[0].contains("fast-forwarded the main checkout"),
        "{lines:?}"
    );
    assert!(h.main.join("landed.txt").is_file());
}

/// In a repo two projects hold, `builds main sync --project P` runs from a
/// folder that no claim names a writer for, and refuses only when it has a
/// question to write.
#[test]
fn main_sync_needs_a_writer_only_to_ask_the_person() {
    let sync = |b: &Behind, given: &str| {
        let args = crate::args::Args::of(
            crate::command::Command::Main(crate::command::main_sync::Sync),
            &words(given),
        )
        .unwrap();
        cmd_sync(&b.tool, &args, &b.scratch.dir)
    };
    let two_projects = |name: &str| {
        let b = behind(name);
        crate::lists::lists_words(&b.tool, &words("init second --repos demo --by tester")).unwrap();
        b
    };

    let clean = two_projects("main-sync-two-projects");
    let mut empty = words("--project second --by");
    empty.push(String::new());
    let empty = crate::args::Args::of(
        crate::command::Command::Main(crate::command::main_sync::Sync),
        &empty,
    )
    .unwrap();
    let refused = cmd_sync(&clean.tool, &empty, &clean.scratch.dir)
        .unwrap_err()
        .text();
    assert!(refused.contains("--by is empty"), "{refused}");
    sync(&clean, "--project second").unwrap();
    assert!(clean.main.join("landed.txt").is_file());

    let held = two_projects("main-sync-two-projects-person");
    commit_file(&held.main, "local.txt", "the person's commit");
    let asked = || {
        crate::lists::store::Store::named(&held.tool.places, "second")
            .unwrap()
            .load()
            .unwrap()
            .questions
    };
    let refused = sync(&held, "--project second").unwrap_err().text();
    assert!(refused.contains("--by"), "{refused}");
    assert!(asked().is_empty());
    sync(&held, "--project second --by tester").unwrap();
    assert_eq!(asked().len(), 1);
    // The question is on the stack, so a later run has nothing to write.
    sync(&held, "--project second").unwrap();
}

/// An agent runs the retry command of an INSTALL FAILED line, install.sh, in
/// a repo two projects hold, with no landing around it. The builds commands
/// the script runs carry the mark that passes the acknowledgement check, as
/// those a landing runs do.
#[test]
fn install_sh_runs_builds_past_the_acknowledgement_check() {
    let scratch = Scratch::new("install-sh-gate");
    let main = scratch.dir.join("agent-instructions");
    crate::testing::repo(&main);
    let script = main.join("install.sh");
    crate::testing::executable(&script, include_str!("../../../install.sh"));
    let bin = scratch.dir.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let said = scratch.dir.join("said");
    // Fails the build, so that the script stops there.
    crate::testing::executable(
        &bin.join("builds"),
        format!(
            "#!/bin/sh\necho \"$1 ${{BUILDS_ACKNOWLEDGED-unset}}\" > '{}'\nexit 1\n",
            said.display()
        ),
    );
    let home = scratch.dir.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let mut path = bin.into_os_string();
    path.push(":");
    path.push(std::env::var_os("PATH").expect("the test run sets it"));
    let out = std::process::Command::new(&script)
        .env("HOME", &home)
        .env("PATH", path)
        .env_remove(crate::ack::PASSED)
        .output()
        .unwrap();
    let said = std::fs::read_to_string(&said).unwrap_or_else(|_| panic!("{out:?}"));
    assert_eq!(said, "bazel 1\n");
}
