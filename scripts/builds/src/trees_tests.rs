use super::*;
use crate::testing::{Scratch, fill};

/// An Xcode tree as xcodebuild leaves it, with <kib> of products.
fn xcode_tree(path: &Path, kib: usize) {
    std::fs::create_dir_all(path.join("Logs/Build")).unwrap();
    std::fs::create_dir_all(path.join("Build/Products")).unwrap();
    std::fs::write(path.join("info.plist"), "plist").unwrap();
    fill(&path.join("Build/Products/app"), kib);
}

fn swiftpm_folder(path: &Path) {
    for dir in ["checkouts", "repositories", "artifacts"] {
        std::fs::create_dir_all(path.join(dir)).unwrap();
    }
    std::fs::write(path.join("workspace-state.json"), "{}").unwrap();
    for config in ["debug", "release"] {
        fill(
            &path
                .join("arm64-apple-macosx")
                .join(config)
                .join("Lib.build/out"),
            8,
        );
    }
    std::os::unix::fs::symlink("arm64-apple-macosx/debug", path.join("debug")).unwrap();
    fill(&path.join("checkouts/dep/debug/file"), 1);
}

#[test]
fn finds_xcode_trees_and_swiftpm_configurations_but_not_what_they_share() {
    let scratch = Scratch::new("trees-find");
    let app = scratch.dir.join("app/.build");
    xcode_tree(&app.join("runApp"), 8);
    xcode_tree(&app.join("nested/unsigned"), 8);
    fill(&app.join("SourcePackages/checkouts/Sparkle/file"), 8);
    std::fs::write(app.join("SourcePackages/workspace-state.json"), "{}").unwrap();
    let found = trees_in(&app).unwrap();
    assert_eq!(
        found,
        vec![
            Tree {
                path: app.join("nested/unsigned"),
                kind: Kind::Xcode
            },
            Tree {
                path: app.join("runApp"),
                kind: Kind::Xcode
            },
        ]
    );

    let kit = scratch.dir.join("kit/.build");
    swiftpm_folder(&kit);
    assert_eq!(
        trees_in(&kit).unwrap(),
        vec![
            Tree {
                path: kit.join("arm64-apple-macosx/debug"),
                kind: Kind::SwiftPm
            },
            Tree {
                path: kit.join("arm64-apple-macosx/release"),
                kind: Kind::SwiftPm
            },
        ]
    );

    let target = scratch.dir.join("target");
    std::fs::create_dir_all(target.join("debug/deps")).unwrap();
    std::fs::write(target.join(".rustc_info.json"), "{}").unwrap();
    xcode_tree(&target.join("debug/stray"), 1);
    assert_eq!(
        trees_in(&target).unwrap(),
        vec![],
        "cargo's folder is aged by its own pass"
    );
}
