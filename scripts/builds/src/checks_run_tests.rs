use super::*;
use crate::testing::{Scratch, git};

/// The scratch folder's machine, which the checks run on.
macro_rules! machine {
    ($scratch:expr) => {
        Machine {
            places: &$scratch.places(),
            system: &$scratch.system(),
        }
    };
}

/// A repo with <files> committed, a `.checks` of <checks> (committed too), and
/// stub programs in tools/ that append their arguments to `log`.
fn repo(scratch: &Scratch, checks: &str) -> std::path::PathBuf {
    let top = scratch.dir.join("repo");
    std::fs::create_dir_all(top.join("tools")).unwrap();
    git(&top, &["init", "-q", "-b", "main"]);
    git(&top, &["config", "user.email", "test@example.com"]);
    git(&top, &["config", "user.name", "test"]);
    stub(
        &top,
        "ok.sh",
        "echo \"ok $*\" >> \"$(git rev-parse --show-toplevel)/log\"\n",
    );
    stub(
        &top,
        "second.sh",
        "echo \"second $*\" >> \"$(git rev-parse --show-toplevel)/log\"\n",
    );
    stub(
        &top,
        "fail.sh",
        "echo \"fail $*\" >> \"$(git rev-parse --show-toplevel)/log\"\necho boom >&2\nexit 3\n",
    );
    stub(
        &top,
        "format.sh",
        "for f in \"$@\"; do printf 'formatted\\n' > \"$f\"; done\n",
    );
    std::fs::write(top.join(".checks"), checks).unwrap();
    git(&top, &["add", "-A"]);
    git(&top, &["commit", "-q", "-m", "Start"]);
    top
}

fn stub(top: &Path, name: &str, body: &str) {
    let path = top.join("tools").join(name);
    crate::testing::executable(&path, format!("#!/bin/sh\n{body}"));
}

fn stage(top: &Path, name: &str, content: &str) {
    std::fs::write(top.join(name), content).unwrap();
    git(top, &["add", name]);
}

fn log(top: &Path) -> String {
    std::fs::read_to_string(top.join("log")).unwrap_or_default()
}

fn staged_content(top: &Path, name: &str) -> String {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(top)
        .args(["show", &format!(":{name}")])
        .output()
        .unwrap();
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn a_run_with_nothing_matching_runs_nothing_and_succeeds() {
    let scratch = Scratch::new("run-none");
    let top = repo(&scratch, "check sh *.sh tools/ok.sh {files}\n");
    stage(&top, "notes.md", "x");
    run_staged(machine!(scratch), &top).unwrap();
    assert_eq!(log(&top), "");
}

#[test]
fn a_check_gets_the_staged_files_it_matches() {
    let scratch = Scratch::new("run-files");
    let top = repo(
        &scratch,
        "check sh *.sh tools/ok.sh {files}\ncheck md *.md tools/second.sh\n",
    );
    stage(&top, "a.sh", "x");
    stage(&top, "b.md", "x");
    run_staged(machine!(scratch), &top).unwrap();
    // The checks run at the same time, so either may log first.
    let mut logged: Vec<String> = log(&top).lines().map(str::to_string).collect();
    logged.sort();
    assert_eq!(logged, ["ok a.sh", "second "]);
}

#[test]
fn a_failing_check_still_lets_the_rest_run_and_the_run_fails() {
    let scratch = Scratch::new("run-fail");
    let top = repo(
        &scratch,
        "check bad *.sh tools/fail.sh\ncheck good *.sh tools/second.sh\n",
    );
    stage(&top, "a.sh", "x");
    let error = run_staged(machine!(scratch), &top).unwrap_err().text();
    // The checks run at the same time, so either may log first.
    let mut logged: Vec<String> = log(&top).lines().map(str::to_string).collect();
    logged.sort();
    assert_eq!(logged, ["fail ", "second "]);
    assert!(error.contains("bad") && !error.contains("good"), "{error}");
}

/// The fixes run first, one at a time, and then every check at the same time
/// over what the fixes wrote. Each check here waits until the other has
/// started, so both checks finish only when they run at the same time.
#[test]
fn the_checks_run_at_the_same_time_after_the_fixes() {
    let scratch = Scratch::new("run-at-once");
    let top = repo(
        &scratch,
        "check one *.txt tools/meet.sh one two {files}\nfix fmt *.txt tools/format.sh {files}\ncheck two *.txt tools/meet.sh two one {files}\n",
    );
    stub(
        &top,
        "meet.sh",
        r#"top="$(git rev-parse --show-toplevel)"
touch "$top/$1.started"
i=0
while [ ! -e "$top/$2.started" ]; do
  i=$((i+1)); [ "$i" -gt 200 ] && exit 9
  sleep 0.05
done
echo "$1 read $(cat "$3")" >> "$top/log"
"#,
    );
    git(&top, &["add", "tools/meet.sh"]);
    git(&top, &["commit", "-q", "-m", "Add meet"]);
    stage(&top, "a.txt", "ugly\n");
    run_staged(machine!(scratch), &top).unwrap();
    let mut logged: Vec<String> = log(&top).lines().map(str::to_string).collect();
    logged.sort();
    assert_eq!(logged, ["one read formatted", "two read formatted"]);
}

#[test]
fn a_fix_stages_again_the_files_it_changed() {
    let scratch = Scratch::new("run-fix");
    let top = repo(&scratch, "fix fmt *.txt tools/format.sh {files}\n");
    stage(&top, "a.txt", "ugly");
    run_staged(machine!(scratch), &top).unwrap();
    assert_eq!(staged_content(&top, "a.txt"), "formatted\n");
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(&top)
        .args(["diff", "--name-only"])
        .output()
        .unwrap();
    assert_eq!(String::from_utf8(out.stdout).unwrap(), "");
}

#[test]
fn a_partly_staged_file_is_refused_by_name_before_any_check_runs() {
    let scratch = Scratch::new("run-partial");
    let top = repo(
        &scratch,
        "fix fmt *.txt tools/format.sh {files}\ncheck ok *.txt tools/ok.sh {files}\n",
    );
    stage(&top, "a.txt", "staged");
    stage(&top, "b.txt", "other");
    std::fs::write(top.join("a.txt"), "staged\nmore, not staged").unwrap();
    let error = run_staged(machine!(scratch), &top).unwrap_err().text();
    assert!(
        error.contains("a.txt") && !error.contains("b.txt"),
        "{error}"
    );
    assert_eq!(log(&top), "");
    assert_eq!(staged_content(&top, "a.txt"), "staged");
    assert_eq!(
        std::fs::read_to_string(top.join("a.txt")).unwrap(),
        "staged\nmore, not staged"
    );
}

#[test]
fn every_partly_staged_file_is_named() {
    let scratch = Scratch::new("run-partial-all");
    let top = repo(&scratch, "check ok *.txt tools/ok.sh {files}\n");
    stage(&top, "a.txt", "1");
    stage(&top, "b.txt", "2");
    std::fs::write(top.join("a.txt"), "1+").unwrap();
    std::fs::write(top.join("b.txt"), "2+").unwrap();
    let error = run_staged(machine!(scratch), &top).unwrap_err().text();
    assert!(
        error.contains("a.txt") && error.contains("b.txt"),
        "{error}"
    );
}

#[test]
fn an_unstaged_file_beside_a_staged_one_is_allowed() {
    let scratch = Scratch::new("run-unstaged-other");
    let top = repo(&scratch, "check ok *.txt tools/ok.sh {files}\n");
    stage(&top, "a.txt", "staged");
    std::fs::write(
        top.join(".checks"),
        "check ok *.txt tools/ok.sh {files}\n# wip\n",
    )
    .unwrap();
    std::fs::write(top.join("untracked.txt"), "x").unwrap();
    run_staged(machine!(scratch), &top).unwrap();
    assert_eq!(log(&top), "ok a.txt\n");
}

#[test]
fn a_fully_staged_file_is_allowed() {
    let scratch = Scratch::new("run-fully-staged");
    let top = repo(&scratch, "check ok *.txt tools/ok.sh {files}\n");
    stage(&top, "a.txt", "staged");
    run_staged(machine!(scratch), &top).unwrap();
    assert_eq!(log(&top), "ok a.txt\n");
}

/// Each check of a hook run sets BUILDS_HOOK_CHECK, so a `builds tool` it
/// runs builds no tool.
#[test]
fn a_hook_check_marks_itself_to_the_programs_it_runs() {
    let scratch = Scratch::new("run-hook-check");
    let top = repo(
        &scratch,
        "check first *.sh tools/ok.sh\ncheck named *.sh tools/named.sh\n",
    );
    stub(
        &top,
        "named.sh",
        "echo \"named $BUILDS_HOOK_CHECK\" >> \"$(git rev-parse --show-toplevel)/log\"\n",
    );
    stage(&top, "a.sh", "x\n");
    git(&top, &["add", "tools/named.sh"]);
    run_staged(machine!(scratch), &top).unwrap();
    assert!(log(&top).contains("named 1\n"), "{}", log(&top));
}

/// `builds checks run` takes the worktree it names, else the current folder,
/// and no longer takes `--since`.
#[test]
fn the_hook_runs_in_the_worktree_it_names() {
    let args = |words: &[&str]| {
        let words: Vec<String> = words.iter().map(|word| word.to_string()).collect();
        crate::args::Args::of(
            crate::command::Command::Checks(crate::command::checks::Run),
            &words,
        )
    };
    assert_eq!(run_worktree(&args(&["/w"]).unwrap()), Path::new("/w"));
    assert_eq!(run_worktree(&args(&[]).unwrap()), Path::new("."));
    assert!(args(&["--since", "origin/main"]).is_err());
}

#[test]
fn a_file_a_fix_hands_that_cannot_be_read_fails_naming_it_and_a_missing_one_is_none() {
    let scratch = Scratch::new("run-unreadable");
    let top = repo(&scratch, "fix fmt *.txt tools/ok.sh {files}\n");
    std::fs::create_dir_all(top.join("a.txt")).unwrap();
    let error = contents(&top, "a.txt").unwrap_err().text();
    assert!(error.contains("a.txt"), "{error}");
    assert_eq!(contents(&top, "gone.txt").unwrap(), None);
}
