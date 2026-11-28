use super::*;
use crate::lists::design_paths::drawing_at;
use crate::testing::{Scratch, git, repo};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Says which places draw alike, and counts its questions.
struct Says {
    alike: &'static [&'static str],
    asked: AtomicUsize,
}

impl Renders for Says {
    fn alike(
        &self,
        _: &Path,
        _: &str,
        _: &str,
        places: &BTreeSet<String>,
    ) -> Result<BTreeSet<String>> {
        self.asked.fetch_add(1, Ordering::SeqCst);
        Ok(places
            .iter()
            .filter(|place| self.alike.contains(&place.as_str()))
            .cloned()
            .collect())
    }
}

fn says(alike: &'static [&'static str]) -> Says {
    Says {
        alike,
        asked: AtomicUsize::new(0),
    }
}

fn set(list: &[&str]) -> BTreeSet<String> {
    list.iter().map(|p| p.to_string()).collect()
}

const A: &str = "design/mocks/A.dc.html";
const B: &str = "design/mocks/B.dc.html";
const TOKENS: &str = "design/system/tokens.json";
const CANVAS: &str = "design/mocks/canvas.json";

/// The text of <path>: for canvas.json, JSON that names a design system or
/// not, with <text> in it; for another file, <text>.
fn canvas_or(path: &str, design_system: bool, text: &str) -> String {
    if path != CANVAS {
        return text.to_string();
    }
    let systems = if design_system {
        r#""designSystems": [{"namespace": "demo"}],"#
    } else {
        ""
    };
    format!(r#"{{{systems} "v": "{text}"}}"#)
}

/// Two commits, `before` and `after`, where `after` rewrites <changed>, and
/// each sameness of <held> places and <sources> over <paths>, as <renders>
/// draws them.
fn between(
    renders: &Says,
    changed: &[&str],
    held: &[&str],
    sources: &[&str],
    paths: &[&str],
) -> Sameness {
    between_in(renders, true, changed, held, sources, paths)
}

/// `between`, in a repo whose canvas.json names a design system or not.
fn between_in(
    renders: &Says,
    design_system: bool,
    changed: &[&str],
    held: &[&str],
    sources: &[&str],
    paths: &[&str],
) -> Sameness {
    let scratch = Scratch::new("design-drawn");
    let dir = scratch.dir.join("repo");
    repo(&dir, "target 1\n");
    for path in [A, B, TOKENS, CANVAS] {
        let file = dir.join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, canvas_or(path, design_system, "one")).unwrap();
        git(&dir, &["add", path]);
    }
    git(&dir, &["commit", "-q", "-m", "before"]);
    for path in changed {
        std::fs::write(dir.join(path), canvas_or(path, design_system, "two")).unwrap();
        git(&dir, &["add", path]);
    }
    git(&dir, &["commit", "-q", "--allow-empty", "-m", "after"]);
    let paths: Vec<String> = paths.iter().map(|p| p.to_string()).collect();
    let asked: BTreeSet<&String> = paths.iter().collect();
    let before = drawing_at(&dir, "HEAD~1", asked.iter().copied()).unwrap();
    let after = drawing_at(&dir, "HEAD", asked.iter().copied()).unwrap();
    Sameness::between(
        renders,
        &dir,
        ("HEAD~1", &before),
        &TipDrawing::new("HEAD", &after),
        &set(held),
        &set(sources),
        &asked,
    )
    .unwrap()
}

#[test]
fn files_that_hold_the_same_bytes_draw_the_same_and_draw_nothing() {
    let renders = says(&[]);
    let same = between(&renders, &[], &[A], &[TOKENS], &[A, TOKENS]);
    assert!(same.path(A) && same.path(TOKENS));
    assert_eq!(renders.asked.load(Ordering::SeqCst), 0);
}

#[test]
fn a_board_is_the_same_when_it_draws_alike_whatever_its_bytes() {
    let renders = says(&[A]);
    let same = between(&renders, &[A, B], &[A, B], &[], &[A, B]);
    assert!(same.path(A));
    assert!(!same.path(B));
    assert_eq!(renders.asked.load(Ordering::SeqCst), 1);
}

#[test]
fn a_shared_file_is_the_same_only_when_every_board_of_the_change_draws_alike() {
    let all = between(
        &says(&[A, B]),
        &[TOKENS, CANVAS],
        &[A, B],
        &[TOKENS],
        &[A, B, TOKENS, CANVAS],
    );
    assert!(all.path(TOKENS) && all.path(CANVAS));
    let one = between(
        &says(&[A]),
        &[TOKENS, CANVAS],
        &[A, B],
        &[TOKENS],
        &[A, B, TOKENS, CANVAS],
    );
    assert!(!one.path(TOKENS) && !one.path(CANVAS));
    assert!(one.path(A) && one.path(B), "their bytes did not change");
}

#[test]
fn a_repo_whose_canvas_names_no_design_system_is_judged_by_bytes_and_draws_nothing() {
    let renders = says(&[A, B]);
    let same = between_in(&renders, false, &[A, CANVAS], &[A, B], &[], &[A, B, CANVAS]);
    assert!(!same.path(A) && !same.path(CANVAS));
    assert!(same.path(B), "its bytes did not change");
    assert_eq!(renders.asked.load(Ordering::SeqCst), 0);
}

#[test]
fn a_shared_file_of_a_change_that_holds_no_board_is_never_the_same() {
    let none = between(&says(&[]), &[TOKENS], &[], &[TOKENS], &[TOKENS]);
    assert!(!none.path(TOKENS));
}

#[test]
fn a_board_the_change_does_not_hold_is_the_same_only_by_its_bytes() {
    let renders = says(&[A, B]);
    let same = between(&renders, &[B], &[A], &[], &[A, B]);
    assert!(same.path(A));
    assert!(!same.path(B), "the person approved no drawing of B");
}

#[test]
fn nothing_draws_the_same_for_a_change_with_no_last_commit() {
    assert!(!Sameness::never().path(A));
}

/// A repo with two commits, `HEAD~1` and `HEAD`.
fn two_commits(scratch: &Scratch) -> PathBuf {
    let dir = scratch.dir.join("repo");
    repo(&dir, "target 1\n");
    std::fs::write(dir.join("f"), "x").unwrap();
    git(&dir, &["add", "f"]);
    git(&dir, &["commit", "-q", "-m", "x"]);
    dir
}

#[test]
fn the_program_is_asked_for_each_place_by_its_flag_and_name() {
    let scratch = Scratch::new("design-drawn-program");
    let program = scratch.script(
        "draws",
        r#"echo "args: $*" >&2
echo "alike board A"
echo "differs component Row""#,
    );
    let asked = set(&[A, "design/system/components/Row/"]);
    let alike = ProgramRenders::of(&scratch.places(), program)
        .alike(&two_commits(&scratch), "HEAD~1", "HEAD", &asked)
        .unwrap();
    assert_eq!(alike, set(&[A]));
}

#[test]
fn a_program_that_leaves_a_place_unanswered_or_fails_is_an_error() {
    let scratch = Scratch::new("design-drawn-silent");
    let silent = ProgramRenders::of(
        &scratch.places(),
        scratch.script("silent", "echo 'alike board A'"),
    );
    let dir = two_commits(&scratch);
    let error = silent
        .alike(&dir, "HEAD~1", "HEAD", &set(&[A, B]))
        .unwrap_err();
    assert!(
        matches!(&error, crate::fail::Fail::Message(m) if m.contains(B) && m.contains("did not say")),
        "{error:?}"
    );
    let failing = ProgramRenders::of(
        &scratch.places(),
        scratch.script("failing", "echo 'no Chrome' >&2; exit 1"),
    );
    let error = failing
        .alike(&dir, "HEAD~1", "HEAD", &set(&[A]))
        .unwrap_err();
    assert!(
        matches!(&error, crate::fail::Fail::Message(m) if m.contains("no Chrome")),
        "{error:?}"
    );
}

/// What `names_design_system` answers for a repo whose canvas.json holds
/// <canvas>, or has none when it is None.
fn names(canvas: Option<&str>) -> Result<bool> {
    let scratch = Scratch::new("design-drawn-canvas");
    let dir = scratch.dir.join("repo");
    repo(&dir, "target 1\n");
    if let Some(text) = canvas {
        let file = dir.join(CANVAS);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, text).unwrap();
        git(&dir, &["add", CANVAS]);
        git(&dir, &["commit", "-q", "-m", "canvas"]);
    }
    names_design_system(&dir, "HEAD")
}

fn refused(canvas: &str, words: &str) {
    let error = names(Some(canvas)).expect_err(canvas);
    assert!(
        matches!(&error, crate::fail::Fail::Message(m) if m.contains(CANVAS) && m.contains(words)),
        "{canvas}: {error:?}"
    );
}

#[test]
fn only_a_canvas_that_names_no_design_system_answers_false() {
    assert!(!names(None).unwrap(), "no canvas.json");
    assert!(
        !names(Some(r#"{"boards": {}}"#)).unwrap(),
        "no designSystems"
    );
    assert!(
        !names(Some(r#"{"designSystems": []}"#)).unwrap(),
        "an empty list"
    );
    assert!(names(Some(r#"{"designSystems": [{"namespace": "demo"}]}"#)).unwrap());
}

#[test]
fn every_malformed_canvas_is_an_error_that_names_the_file() {
    refused("not json", "is not a canvas");
    for top in ["[]", r#""demo""#, "5", "null"] {
        refused(top, "is not a canvas");
    }
    for wrong in [r#""demo""#, "5", r#"{"namespace": "demo"}"#, "true"] {
        refused(
            &format!(r#"{{"designSystems": {wrong}}}"#),
            "is not a canvas",
        );
    }
    refused(
        r#"{"designSystems": [{"namespace": "a"}, {"namespace": "b"}]}"#,
        "more than one",
    );
    for entry in [r#"{"namespace": "Bad Name"}"#, r#"{"namespace": ""}"#] {
        refused(
            &format!(r#"{{"designSystems": [{entry}]}}"#),
            "design system",
        );
    }
    for entry in ["{}", r#""demo""#, r#"{"namespace": 5}"#] {
        refused(
            &format!(r#"{{"designSystems": [{entry}]}}"#),
            "is not a canvas",
        );
    }
}

/// A repo with commits `one`, `two` and `three`, and a builds program whose
/// `shots draws` says each board alike and logs its arguments, one line a
/// call.
fn counting(scratch: &Scratch) -> (PathBuf, ProgramRenders, PathBuf) {
    let dir = scratch.dir.join("repo");
    repo(&dir, "target 1\n");
    for name in ["one", "two", "three"] {
        std::fs::write(dir.join("f"), name).unwrap();
        git(&dir, &["add", "f"]);
        git(&dir, &["commit", "-q", "-m", name]);
        git(&dir, &["tag", name]);
    }
    let log = scratch.dir.join("calls");
    let program = scratch.script(
        "draws",
        &format!(
            r#"echo "$*" >> {log}
while [ $# -gt 0 ]; do
  case "$1" in --board) echo "alike board $2"; shift;; esac
  shift
done"#,
            log = log.display()
        ),
    );
    (dir, ProgramRenders::of(&scratch.places(), program), log)
}

fn calls(log: &Path) -> Vec<String> {
    std::fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .map(str::to_string)
        .collect()
}

#[test]
fn the_answer_for_a_pair_of_commits_is_drawn_once() {
    let scratch = Scratch::new("design-drawn-cache");
    let (dir, renders, log) = counting(&scratch);
    let a = set(&[A]);
    assert_eq!(renders.alike(&dir, "one", "two", &a).unwrap(), a);
    assert_eq!(calls(&log).len(), 1);
    // The same pair again draws nothing.
    assert_eq!(renders.alike(&dir, "one", "two", &a).unwrap(), a);
    assert_eq!(renders.alike(&dir, "one", "two", &a).unwrap(), a);
    assert_eq!(calls(&log).len(), 1);
    // A place of the pair never drawn is asked for alone.
    let both = set(&[A, B]);
    assert_eq!(renders.alike(&dir, "one", "two", &both).unwrap(), both);
    let said = calls(&log);
    assert_eq!(said.len(), 2);
    assert!(
        said[1].contains("--board B") && !said[1].contains("--board A"),
        "{said:?}"
    );
    // Another pair draws again.
    renders.alike(&dir, "one", "three", &a).unwrap();
    renders.alike(&dir, "two", "three", &a).unwrap();
    assert_eq!(calls(&log).len(), 4);
}

#[test]
fn an_answer_that_said_differs_is_kept_too_and_a_failure_is_not() {
    let scratch = Scratch::new("design-drawn-cache-differs");
    let dir = scratch.dir.join("repo");
    repo(&dir, "target 1\n");
    std::fs::write(dir.join("f"), "x").unwrap();
    git(&dir, &["add", "f"]);
    git(&dir, &["commit", "-q", "-m", "x"]);
    let log = scratch.dir.join("calls");
    let said = |body: &str| {
        ProgramRenders::of(
            &scratch.places(),
            scratch.script("draws", &format!("echo run >> {}\n{body}", log.display())),
        )
    };
    let a = set(&[A]);
    let failing = said("echo 'no Chrome' >&2; exit 1");
    assert!(failing.alike(&dir, "HEAD~1", "HEAD", &a).is_err());
    let differs = said("echo 'differs board A'");
    assert!(
        differs
            .alike(&dir, "HEAD~1", "HEAD", &a)
            .unwrap()
            .is_empty()
    );
    assert!(
        differs
            .alike(&dir, "HEAD~1", "HEAD", &a)
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        calls(&log).len(),
        2,
        "the failure drew once, `differs` once"
    );
}

/// Says every place it is asked about draws alike, and fails, as the shots
/// checker does, on a component folder that holds no preview.
struct Checker {
    asked: std::sync::Mutex<Vec<BTreeSet<String>>>,
}

impl Renders for Checker {
    fn alike(
        &self,
        top: &Path,
        before: &str,
        after: &str,
        places: &BTreeSet<String>,
    ) -> Result<BTreeSet<String>> {
        for place in places {
            let preview = format!("{place}preview.html");
            if PlaceKind::of(place) == PlaceKind::Component
                && !boards::exists_in(top, before, &preview)?
                && !boards::exists_in(top, after, &preview)?
            {
                fail!("component {place} exists at neither {before} nor {after}");
            }
        }
        self.asked.lock().unwrap().push(places.clone());
        Ok(places.clone())
    }
}

#[test]
fn a_held_component_folder_that_holds_no_preview_draws_nothing_at_both_commits() {
    const ROW: &str = "design/system/components/Row/";
    const SRC: &str = "design/system/components/src/";
    const CSS: &str = "design/system/components/src/ios.css";
    let scratch = Scratch::new("design-drawn-no-preview");
    let dir = scratch.dir.join("repo");
    repo(&dir, "target 1\n");
    for (path, text) in [
        (CANVAS, canvas_or(CANVAS, true, "one")),
        (&format!("{ROW}preview.html") as &str, "row".to_string()),
        (CSS, "one".to_string()),
    ] {
        let file = dir.join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, text).unwrap();
        git(&dir, &["add", path]);
    }
    git(&dir, &["commit", "-q", "-m", "before"]);
    std::fs::write(dir.join(CSS), "two").unwrap();
    git(&dir, &["commit", "-q", "-am", "after"]);
    let paths = set(&[ROW, SRC, CSS]);
    let asked: BTreeSet<&String> = paths.iter().collect();
    let before = drawing_at(&dir, "HEAD~1", asked.iter().copied()).unwrap();
    let after = drawing_at(&dir, "HEAD", asked.iter().copied()).unwrap();
    let checker = Checker {
        asked: std::sync::Mutex::new(Vec::new()),
    };
    let same = Sameness::between(
        &checker,
        &dir,
        ("HEAD~1", &before),
        &TipDrawing::new("HEAD", &after),
        &set(&[ROW, SRC]),
        &set(&[CSS]),
        &asked,
    )
    .unwrap();
    assert!(same.path(ROW) && same.path(SRC) && same.path(CSS));
    assert_eq!(*checker.asked.lock().unwrap(), [set(&[ROW])]);
}

#[test]
fn a_change_whose_only_component_folder_holds_no_preview_shows_no_drawing_a_source_could_change() {
    const SRC: &str = "design/system/components/src/";
    let scratch = Scratch::new("design-drawn-only-sources");
    let dir = scratch.dir.join("repo");
    repo(&dir, "target 1\n");
    for (path, text) in [
        (CANVAS, canvas_or(CANVAS, true, "one")),
        (TOKENS, "one".to_string()),
        ("design/system/components/src/ios.css", "one".to_string()),
    ] {
        let file = dir.join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, text).unwrap();
        git(&dir, &["add", path]);
    }
    git(&dir, &["commit", "-q", "-m", "before"]);
    std::fs::write(dir.join(TOKENS), "two").unwrap();
    git(&dir, &["commit", "-q", "-am", "after"]);
    let paths = set(&[SRC, TOKENS]);
    let asked: BTreeSet<&String> = paths.iter().collect();
    let before = drawing_at(&dir, "HEAD~1", asked.iter().copied()).unwrap();
    let after = drawing_at(&dir, "HEAD", asked.iter().copied()).unwrap();
    let renders = says(&[]);
    let same = Sameness::between(
        &renders,
        &dir,
        ("HEAD~1", &before),
        &TipDrawing::new("HEAD", &after),
        &set(&[SRC]),
        &set(&[TOKENS]),
        &asked,
    )
    .unwrap();
    assert!(same.path(SRC));
    assert!(!same.path(TOKENS));
    assert_eq!(renders.asked.load(Ordering::SeqCst), 0);
}
