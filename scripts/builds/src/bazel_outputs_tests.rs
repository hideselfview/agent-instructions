use super::*;

/// Makes an output base in <root> for the checkout <checkout>.
fn base(root: &Path, name: &str, checkout: &Path) -> PathBuf {
    let path = root.join(name);
    std::fs::create_dir_all(path.join("execroot")).unwrap();
    std::fs::write(path.join(MARKER), format!("{}", checkout.display())).unwrap();
    path
}

/// The output bases are the folders with a marker, each naming its
/// checkout; Bazel's install folder and a stray file are none.
#[test]
fn lists_the_folders_that_name_a_checkout() {
    let scratch = crate::testing::Scratch::new("bazel-outputs-list");
    let root = scratch.dir.join("root");
    let live = scratch.dir.join("live");
    std::fs::create_dir_all(&live).unwrap();
    let gone_top = scratch.dir.join("gone");
    let kept = base(&root, "a", &live);
    let dropped = base(&root, "b", &gone_top);
    std::fs::create_dir_all(root.join("install/abc")).unwrap();
    std::fs::write(root.join("stray"), "").unwrap();
    let bases = list_in(&root).unwrap();
    assert_eq!(
        bases,
        [
            OutputBase {
                path: kept.clone(),
                checkout: live.clone()
            },
            OutputBase {
                path: dropped.clone(),
                checkout: gone_top.clone()
            }
        ]
    );
    assert_eq!(
        gone(bases.clone())
            .into_iter()
            .map(|b| b.path)
            .collect::<Vec<_>>(),
        [dropped]
    );
    assert_eq!(
        of_checkouts(bases, &[live.as_path()])
            .into_iter()
            .map(|b| b.path)
            .collect::<Vec<_>>(),
        [kept]
    );
    assert!(list_in(&scratch.dir.join("none")).unwrap().is_empty());
}
