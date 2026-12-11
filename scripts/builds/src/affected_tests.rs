use super::*;
use crate::testing::{Scratch, git, git_out};

fn write(top: &Path, path: &str, text: &str) {
    let file = top.join(path);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, text).unwrap();
}

fn strings(words: &[&str]) -> Vec<String> {
    words.iter().map(|word| word.to_string()).collect()
}

/// A repo at <top> with one commit of `a/kept` and `a/gone`.
fn repo(top: &Path) {
    write(top, "a/kept", "kept");
    write(top, "a/gone", "gone");
    git(top, &["init", "-q", "-b", "main"]);
    git(top, &["add", "-A"]);
    git(top, &["commit", "-q", "-m", "base"]);
}

fn files(top: &Path, tree: &str) -> String {
    git_out(top, &["ls-tree", "-r", "--name-only", tree])
}

/// `--affected` compares the checkout's files as they are, so its tree holds
/// the edits and the new files and lacks the deleted ones, and the checkout's
/// index stays as it was. The hook compares what is staged.
#[test]
fn the_working_tree_holds_every_change_and_the_staged_one_only_the_index_s() {
    let scratch = Scratch::new("affected-trees");
    let top = scratch.dir.join("ws");
    repo(&top);
    write(&top, "a/staged", "staged");
    git(&top, &["add", "a/staged"]);
    write(&top, "a/untracked", "untracked");
    std::fs::remove_file(top.join("a/gone")).unwrap();
    let before = git_out(&top, &["status", "--porcelain"]);
    assert_eq!(
        files(&top, &working(&top).unwrap()),
        "a/kept\na/staged\na/untracked"
    );
    assert_eq!(
        files(&top, &staged(&top).unwrap()),
        "a/gone\na/kept\na/staged"
    );
    assert_eq!(git_out(&top, &["status", "--porcelain"]), before);
}

/// The folder of a compared tree holds that tree's files and no other, after
/// another tree, after an edit in it, and after a git that left its lock.
#[test]
fn the_folder_holds_the_tree_s_files_and_no_other() {
    let scratch = Scratch::new("affected-materialize");
    let top = scratch.dir.join("ws");
    repo(&top);
    let first = committed(&top, "HEAD").unwrap();
    write(&top, "a/kept", "changed");
    write(&top, "b/new", "new");
    let second = working(&top).unwrap();
    let folder = scratch.dir.join("tree");
    let index = scratch.dir.join("index");
    let git_dir = top.join(".git");
    materialize(&git_dir, &second, &folder, &index).unwrap();
    write(&folder, "a/kept", "edited in the folder");
    write(&folder, "stray", "stray");
    std::fs::write(scratch.dir.join("index.lock"), "").unwrap();
    materialize(&git_dir, &first, &folder, &index).unwrap();
    let read = |path: &str| std::fs::read_to_string(folder.join(path)).ok();
    assert_eq!(read("a/kept").as_deref(), Some("kept"));
    assert_eq!(read("a/gone").as_deref(), Some("gone"));
    assert_eq!(read("b/new"), None);
    assert_eq!(read("stray"), None);
}

/// A change from a tree with no MODULE.bazel, such as the commit that adds it,
/// alters every target, and one that changes nothing alters none; neither
/// asks Bazel.
#[test]
fn a_tree_with_no_module_alters_everything_and_the_same_tree_nothing() {
    let scratch = Scratch::new("affected-no-module");
    let top = scratch.dir.join("ws");
    repo(&top);
    let first = committed(&top, "HEAD").unwrap();
    write(&top, "MODULE.bazel", "");
    let second = working(&top).unwrap();
    assert_eq!(between(&top, &first, &second).unwrap(), Altered::Everything);
    assert_eq!(between(&top, &second, &second).unwrap().reach(), None);
}

/// bazel-diff's list names every altered target, and those at distance 0
/// changed themselves.
#[test]
fn the_impacted_list_tells_the_targets_that_changed_themselves() {
    let altered = read(
        r#"[{"label":"//a:a","targetDistance":0,"packageDistance":0},
            {"label":"//b:b_test","targetDistance":1,"packageDistance":1}]"#,
    )
    .unwrap();
    assert_eq!(
        altered,
        Altered::Targets {
            all: strings(&["//a:a", "//b:b_test"]),
            direct: strings(&["//a:a"]),
        }
    );
    assert_eq!(
        altered.reach().unwrap(),
        r#"(set("//a:a" "//b:b_test") except attr(tags, "[\[ ]manual[,\]]", //...))"#
    );
    assert_eq!(
        altered.directly().unwrap(),
        r#"(set("//a:a") except attr(tags, "[\[ ]manual[,\]]", //...))"#
    );
}
