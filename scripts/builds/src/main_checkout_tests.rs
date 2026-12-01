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

/// Health names a project's main checkout whose main lacks commits that
/// origin/main has, with the command that fast-forwards it, and sends a
/// checkout with the person's own commits to the stack; a repo with no main checkout on this Mac
/// is no finding.
#[test]
fn health_lists_a_project_main_checkout_behind_origin_main() {
    let scratch = Scratch::new("main-checkout-behind");
    let tool = scratch.tool(0);
    crate::lists::lists_words(&tool, &words("init demo --repos demo,absent --by tester")).unwrap();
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
    let found = || {
        findings(
            &tool.places.home,
            &crate::lists::store::load_all(&tool.places),
        )
    };
    assert!(found().is_empty(), "a current main checkout is no finding");

    // Another clone lands a commit, and a fetch here sees it.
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
    let behind = found();
    assert_eq!(behind.len(), 1, "{behind:?}");
    assert_eq!(behind[0].kind, crate::health::FindingKind::MainCheckout);
    assert_eq!(
        behind[0].advice.command.as_deref(),
        Some("builds main sync")
    );
    assert!(
        behind[0].advice.text.starts_with(&format!(
            "checkout: the main checkout {} lacks 1 commit that origin/main has",
            main.display()
        )),
        "{behind:?}"
    );

    // The person's own commit stops the fast-forward.
    commit_file(&main, "local.txt", "the person's commit");
    let blocked = found();
    assert_eq!(blocked.len(), 1, "{blocked:?}");
    assert!(
        blocked[0].advice.command.is_none()
            && blocked[0].advice.text.contains("the stack asks the person"),
        "{blocked:?}"
    );

    git_out(&main, &["reset", "-q", "--hard", "origin/main"]);
    assert!(
        found().is_empty(),
        "a fast-forwarded main checkout is no finding"
    );
}

/// Health lists a main checkout whose last install failed, with the step and
/// the command that installs again, until an install succeeds; no record is no
/// finding.
#[test]
fn health_lists_a_failed_install_until_an_install_succeeds() {
    let scratch = Scratch::new("main-checkout-install");
    let tool = scratch.tool(0);
    crate::lists::lists_words(&tool, &words("init demo --repos demo --by tester")).unwrap();
    let main = tool.places.home.join("dev/demo");
    std::fs::create_dir_all(&main).unwrap();
    git_out(&main, &["init", "-q", "-b", "main"]);
    identify(&main);
    commit_file(&main, "base.txt", "base");
    git_out(&main, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
    let found = || {
        findings(
            &tool.places.home,
            &crate::lists::store::load_all(&tool.places),
        )
    };
    assert!(found().is_empty(), "no install record is no finding");

    let record = main.join(".git/builds-install");
    let sha = git_out(&main, &["rev-parse", "HEAD"]);
    std::fs::write(
        &record,
        format!("failed {sha} building builds with cargo\n"),
    )
    .unwrap();
    let failed = found();
    assert_eq!(failed.len(), 1, "{failed:?}");
    assert_eq!(
        failed[0].advice.command.as_deref(),
        Some(format!("{}/install.sh", main.display()).as_str())
    );
    assert!(
        failed[0].advice.text.contains(&sha[..8])
            && failed[0].advice.text.contains("building builds with cargo")
            && failed[0].advice.text.contains("older than origin/main"),
        "{failed:?}"
    );

    std::fs::write(&record, format!("ok {sha}\n")).unwrap();
    assert!(found().is_empty(), "a successful install clears it");

    // A record that names no step is broken, and health says so.
    std::fs::write(&record, format!("failed {sha}\n")).unwrap();
    let broken = found();
    assert_eq!(broken.len(), 1, "{broken:?}");
    assert!(
        broken[0]
            .advice
            .text
            .contains("could not read how the last install")
            && broken[0].advice.text.contains("neither `ok COMMIT`"),
        "{broken:?}"
    );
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
        by: "health".to_string(),
    };
    let lines = settle(&b.tool.places, Some("demo"), &b.main, &stamp);
    assert!(
        lines.len() == 1 && lines[0].contains("asked the person on the stack"),
        "{lines:?}"
    );
    let again = settle(&b.tool.places, Some("demo"), &b.main, &stamp);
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
    let lines = settle(&clean.tool.places, Some("demo"), &clean.main, &stamp);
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
fn main_sync_and_the_health_fix_pass_fast_forward_a_clean_main_checkout() {
    let b = behind("main-sync");
    let args = crate::args::Args::of(
        crate::command::Command::Main(crate::command::main_sync::Sync),
        &words("--project demo --by tester"),
    )
    .unwrap();
    cmd_sync(&b.tool, &args, &b.scratch.dir).unwrap();
    assert!(b.main.join("landed.txt").is_file());

    let h = behind("health-fix");
    let lines = crate::health_fix::forward_main_checkouts(&h.tool).unwrap();
    assert!(
        lines[0].contains("fast-forwarded the main checkout"),
        "{lines:?}"
    );
    assert!(h.main.join("landed.txt").is_file());
}
