//! The folders whose paths name one checkout in what a compile reads and
//! writes: the folder cargo runs rustc in, and the checkout that `builds
//! cargo` builds (`VARIABLE`). cargo runs rustc for a workspace crate in the
//! workspace's folder, and for a dependency in the dependency's own source
//! folder in the cargo home, but writes every crate's outputs into the
//! checkout's target. So a dependency's arguments name the checkout through
//! `--out-dir`, `-L` and `--extern`, though its source folder is the same in
//! every checkout. A compile's key and the texts of its record in the hit
//! store (compile_hits.rs) write each of the two as a mark, so the same
//! compile in two checkouts has one key, and a record made in one checkout
//! reads as the other's.

use std::path::{Path, PathBuf};

/// The variable through which `builds cargo` names the top of the checkout
/// it runs cargo in to the compiler wrapper.
pub const VARIABLE: &str = "BUILDS_CARGO_CHECKOUT";

/// What the folder rustc runs in becomes.
const FOLDER_MARK: &str = "\u{0}folder\u{0}";

/// What the checkout becomes. rustc writes no NUL in a path or a message, so
/// neither mark names anything else.
const CHECKOUT_MARK: &str = "\u{0}checkout\u{0}";

/// The folder a compile runs in and the checkout it builds.
#[derive(Debug, Clone)]
pub struct Roots {
    folder: PathBuf,
    checkout: Option<PathBuf>,
}

impl Roots {
    /// The roots of a compile in <folder> of the checkout <checkout>.
    pub fn of(folder: &Path, checkout: Option<&Path>) -> Roots {
        Roots {
            folder: folder.to_path_buf(),
            checkout: checkout.map(Path::to_path_buf),
        }
    }

    /// The folder rustc runs in.
    pub fn folder(&self) -> &Path {
        &self.folder
    }

    /// The checkout `builds cargo` builds, None outside `builds cargo`.
    pub fn checkout(&self) -> Option<&Path> {
        self.checkout.as_deref()
    }

    /// The roots as texts; None when one is no text.
    pub fn texts(&self) -> Option<Vec<&str>> {
        std::iter::once(&self.folder)
            .chain(&self.checkout)
            .map(|root| root.to_str())
            .collect()
    }

    /// Each root as text with its mark, the longest first, since the folder
    /// may be in the checkout.
    fn marks(&self) -> Vec<(String, &'static str)> {
        let mut marks = vec![(self.folder.to_string_lossy().into_owned(), FOLDER_MARK)];
        if let Some(checkout) = &self.checkout {
            marks.push((checkout.to_string_lossy().into_owned(), CHECKOUT_MARK));
        }
        marks.sort_by_key(|(root, _)| std::cmp::Reverse(root.len()));
        marks
    }

    /// <text> with each root, and the start of each path in a root, as its
    /// mark.
    pub fn marked(&self, text: &str) -> String {
        let marks = self.marks();
        if let Some((_, mark)) = marks.iter().find(|(root, _)| root == text) {
            return mark.to_string();
        }
        let mut text = text.to_string();
        for (root, mark) in marks {
            text = text.replace(&format!("{root}/"), &format!("{mark}/"));
        }
        text
    }

    /// <text>, which `marked` wrote for a compile with the same marks, with
    /// each mark as this compile's root.
    pub fn unmarked(&self, text: &str) -> String {
        self.marks()
            .into_iter()
            .fold(text.to_string(), |text, (root, mark)| {
                text.replace(mark, &root)
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dependencys_paths_in_the_checkout_read_the_same_in_every_checkout() {
        let source = Path::new("/home/.cargo/registry/src/x-1.0");
        let one = Roots::of(source, Some(Path::new("/v/one")));
        let two = Roots::of(source, Some(Path::new("/v/two")));
        let words = |checkout: &str| {
            format!(
                "--out-dir {checkout}/target/debug/build/x/1/out {source}/src/lib.rs",
                source = source.display()
            )
        };
        assert_eq!(one.marked(&words("/v/one")), two.marked(&words("/v/two")));
        assert_eq!(two.unmarked(&one.marked(&words("/v/one"))), words("/v/two"));
    }

    #[test]
    fn a_workspace_folder_in_the_checkout_takes_its_own_mark() {
        let roots = Roots::of(
            Path::new("/v/one/scripts/builds"),
            Some(Path::new("/v/one")),
        );
        let marked = roots.marked("/v/one/scripts/builds/src/a.rs /v/one/other /v/one10/x");
        assert_eq!(
            marked,
            format!("{FOLDER_MARK}/src/a.rs {CHECKOUT_MARK}/other /v/one10/x")
        );
        assert_eq!(roots.marked("/v/one"), CHECKOUT_MARK);
        assert_eq!(roots.marked("/v/one/scripts/builds"), FOLDER_MARK);
    }
}
