use super::*;
use crate::testing::Scratch;

fn write(top: &Path, path: &str) {
    let file = top.join(path);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, "x").unwrap();
}

fn paths(paths: &[&str]) -> Vec<String> {
    paths.iter().map(|path| path.to_string()).collect()
}

/// A file's label is its nearest package's, a deleted file's is its
/// package's `:all`, a root file's is the root package's, and a file under an
/// ignored folder or in no package has none.
#[test]
fn a_changed_file_gets_its_nearest_package_s_label() {
    let scratch = Scratch::new("affected-labels");
    let top = scratch.dir.join("ws");
    for path in [
        "BUILD.bazel",
        "MODULE.bazel",
        "bae-store/BUILD.bazel",
        "bae-store/src/lib.rs",
        "bae-store/src/sql/store.sql",
        "bae-store/tests/BUILD",
        "bae-store/tests/open.rs",
        "website/index.html",
    ] {
        write(&top, path);
    }
    std::fs::write(top.join(".bazelignore"), "# generated\nwebsite/\n\n").unwrap();
    let labels = labels_of(
        &top,
        &paths(&[
            "bae-store/src/lib.rs",
            "./bae-store/src/sql/store.sql",
            "bae-store/tests/open.rs",
            "bae-store/src/gone.rs",
            "bae-store/src/also_gone.rs",
            "MODULE.bazel",
            "website/index.html",
        ]),
    )
    .unwrap();
    assert_eq!(
        labels,
        [
            "//bae-store:src/lib.rs",
            "//bae-store:src/sql/store.sql",
            "//bae-store/tests:open.rs",
            "//bae-store:all",
            "//:MODULE.bazel",
        ]
    );
}

#[test]
fn a_file_in_no_package_has_no_label() {
    let scratch = Scratch::new("affected-no-package");
    let top = scratch.dir.join("ws");
    write(&top, "notes/a.md");
    write(&top, "lib/BUILD.bazel");
    assert!(
        labels_of(&top, &paths(&["notes/a.md", "notes/gone.md"]))
            .unwrap()
            .is_empty()
    );
}

#[test]
fn the_queries_name_every_label_quoted() {
    let labels = paths(&["//a:x.rs", "//b:all"]);
    assert_eq!(
        rdeps(&labels, None),
        r#"rdeps(//..., set("//a:x.rs" "//b:all"))"#
    );
    assert_eq!(
        rdeps(&labels, Some(2)),
        r#"rdeps(//..., set("//a:x.rs" "//b:all"), 2)"#
    );
    assert_eq!(
        pattern_rdeps(&labels, Some(1)),
        r#"rdeps(//..., set("//a:x.rs" "//b:all"), 1) except attr(tags, "[\[ ]manual[,\]]", //...)"#
    );
}

/// The branch's changes are what it committed since its merge base with
/// origin/main, its uncommitted and deleted files, and its untracked ones,
/// each once; main's own later commits are none of them.
#[test]
fn the_branch_s_changes_are_its_commits_its_edits_and_its_new_files() {
    use crate::testing::git;
    let scratch = Scratch::new("affected-changed");
    let top = scratch.dir.join("ws");
    for path in ["a/kept.rs", "a/gone.rs", "b/main.rs"] {
        write(&top, path);
    }
    git(&top, &["init", "-q", "-b", "main"]);
    git(&top, &["add", "-A"]);
    git(&top, &["commit", "-q", "-m", "base"]);
    git(&top, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
    git(&top, &["checkout", "-q", "-b", "work"]);
    write(&top, "a/committed.rs");
    git(&top, &["add", "-A"]);
    git(&top, &["commit", "-q", "-m", "work"]);
    std::fs::write(top.join("a/kept.rs"), "edited").unwrap();
    std::fs::remove_file(top.join("a/gone.rs")).unwrap();
    write(&top, "c/new.rs");
    assert_eq!(
        changed_paths(&top).unwrap(),
        ["a/committed.rs", "a/gone.rs", "a/kept.rs", "c/new.rs"]
    );
}

/// A query's answer leaves out the changed files' own labels, and a label
/// that query found no target for is a file that no target reads.
#[test]
fn an_answer_keeps_the_targets_and_names_the_files_no_target_reads() {
    let labels = paths(&["//a:x.rs", "//a:notes.md"]);
    let found = found(
        &labels,
        "//a:x.rs\n//a:a\n//b:b_test\n",
        "ERROR: no such target '//a:notes.md': target 'notes.md' not declared in package 'a'\n\
         INFO: Empty results\n",
    );
    assert_eq!(found.targets, ["//a:a", "//b:b_test"]);
    assert_eq!(found.read_by_none, ["//a:notes.md"]);
}
