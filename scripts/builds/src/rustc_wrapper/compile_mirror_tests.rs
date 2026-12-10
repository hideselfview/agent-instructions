use super::*;
use crate::testing::Scratch;

fn mapping() -> Mapping {
    Mapping::of(
        &Request {
            folder: "/Users/a/dev/w".to_string(),
            prefixes: vec!["/Users/a".to_string(), "/Volumes/Builds".to_string()],
            toolchains: "/Users/a/.rustup/toolchains".to_string(),
            args: Vec::new(),
            variables: Vec::new(),
        },
        Path::new("/Volumes/Builds/.compile-mirror/mac"),
        Path::new("/Users/b/.rustup/toolchains"),
    )
}

/// A sender's path becomes its mirror's wherever a path starts, and its
/// toolchain this host's.
#[test]
fn the_senders_paths_become_the_mirrors() {
    let mapping = mapping();
    assert_eq!(
        mapping.to_mirror("-L dependency=/Volumes/Builds/bae/w/target/debug/build/x/1/out"),
        "-L dependency=/Volumes/Builds/.compile-mirror/mac/Volumes/Builds/bae/w/target/debug/build/x/1/out"
    );
    assert_eq!(
        mapping.to_mirror("/Users/a/.cargo/registry/src/x/lib.rs"),
        "/Volumes/Builds/.compile-mirror/mac/Users/a/.cargo/registry/src/x/lib.rs"
    );
    assert_eq!(
        mapping.to_mirror("/Users/a/.rustup/toolchains/1.0-aarch64-apple-darwin/bin/rustc"),
        "/Users/b/.rustup/toolchains/1.0-aarch64-apple-darwin/bin/rustc"
    );
    assert_eq!(
        mapping.to_mirror("serde=/Users/a/x:/Users/a"),
        "serde=/Volumes/Builds/.compile-mirror/mac/Users/a/x:/Volumes/Builds/.compile-mirror/mac/Users/a"
    );
}

/// A prefix inside another path, or followed by more of a name, is no path
/// of the sender's.
#[test]
fn a_prefix_counts_only_where_a_path_starts() {
    let mapping = mapping();
    assert_eq!(mapping.to_mirror("/x/Users/a/y"), "/x/Users/a/y");
    assert_eq!(mapping.to_mirror("/Users/ab/y"), "/Users/ab/y");
    assert_eq!(
        mapping.to_mirror("bae-users/src/lib.rs"),
        "bae-users/src/lib.rs"
    );
}

/// What rustc wrote with the mirror's paths reads as the sender's.
#[test]
fn the_mirrors_paths_read_back_as_the_senders() {
    let mapping = mapping();
    let line = format!(
        "{{\"artifact\":\"{}\"}}",
        mapping.to_mirror("/Volumes/Builds/bae/w/target/libx.rmeta")
    );
    assert_eq!(
        mapping.to_sender(&line),
        "{\"artifact\":\"/Volumes/Builds/bae/w/target/libx.rmeta\"}"
    );
    assert_eq!(
        mapping.remap_arg(),
        "--remap-path-prefix=/Volumes/Builds/.compile-mirror/mac="
    );
}

/// The mirror lacks a file it does not hold, and one it holds with another
/// size or time.
#[test]
fn the_mirror_lacks_what_differs_from_the_sender() {
    let scratch = Scratch::new("compile-mirror-lacks");
    let (sender, mirror) = (scratch.dir.join("sender"), scratch.dir.join("mirror"));
    std::fs::create_dir_all(&sender).unwrap();
    let file = |name: &str, text: &str| {
        let path = sender.join(name);
        std::fs::write(&path, text).unwrap();
        Have::of(&path).unwrap()
    };
    let (same, changed, missing) = (
        file("same", "a"),
        file("changed", "b"),
        file("missing", "c"),
    );
    for have in [&same, &changed] {
        let here = in_mirror(&mirror, &have.path);
        std::fs::create_dir_all(here.parent().unwrap()).unwrap();
        std::fs::copy(&have.path, &here).unwrap();
        std::fs::File::options()
            .write(true)
            .open(&here)
            .unwrap()
            .set_modified(std::fs::metadata(&have.path).unwrap().modified().unwrap())
            .unwrap();
    }
    std::fs::write(in_mirror(&mirror, &changed.path), "bb").unwrap();
    assert_eq!(
        lacking(&mirror, &[same, changed, missing]).unwrap(),
        vec![1, 2]
    );
}

/// The files of the archive land at their paths in the mirror, with their
/// times, and no staging folder stays.
#[test]
fn the_sent_files_land_at_their_paths_in_the_mirror() {
    let scratch = Scratch::new("compile-mirror-receive");
    let (sender, mirror) = (scratch.dir.join("sender"), scratch.dir.join("mirror"));
    std::fs::create_dir_all(sender.join("src")).unwrap();
    let source = sender.join("src/lib.rs");
    std::fs::write(&source, "pub fn x() {}").unwrap();
    let archive = std::process::Command::new("tar")
        .args(["--format=pax", "-cf", "-", "-C", "/"])
        .arg(source.strip_prefix("/").unwrap())
        .output()
        .unwrap();
    assert!(archive.status.success());
    receive(&mut archive.stdout.as_slice(), &mirror, None).unwrap();
    let here = in_mirror(&mirror, &source.display().to_string());
    assert_eq!(std::fs::read_to_string(&here).unwrap(), "pub fn x() {}");
    assert!(Have::of(&here).unwrap().same(&Have::of(&source).unwrap()));
    assert_eq!(
        std::fs::read_dir(&mirror)
            .unwrap()
            .filter(|entry| entry
                .as_ref()
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with(".staging"))
            .count(),
        0
    );
}

/// The dep-info that rustc wrote with the mirror's paths names the sender's,
/// and keeps its time, which cargo on the sender compares.
#[test]
fn the_dep_info_names_the_senders_paths() {
    let scratch = Scratch::new("compile-mirror-dep-info");
    let file = scratch.dir.join("x-abc.d");
    let mapping = mapping();
    let mirrored = mapping.to_mirror("/Volumes/Builds/bae/w/target/x-abc.rmeta");
    std::fs::write(&file, format!("{mirrored}: src/lib.rs\n")).unwrap();
    let before =
        std::fs::metadata(&file).unwrap().modified().unwrap() - std::time::Duration::from_secs(60);
    std::fs::File::options()
        .write(true)
        .open(&file)
        .unwrap()
        .set_modified(before)
        .unwrap();
    dep_info_as_sender(&file, &mapping).unwrap();
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "/Volumes/Builds/bae/w/target/x-abc.rmeta: src/lib.rs\n"
    );
    assert_eq!(
        std::fs::metadata(&file).unwrap().modified().unwrap(),
        before
    );
}

/// The prune deletes a staging folder that an ended run left, and keeps
/// every file of the mirror, however long ago a compile read it: those go
/// only under the floor.
#[test]
fn the_prune_deletes_only_staging_folders_that_ended_runs_left() {
    let scratch = Scratch::new("compile-mirror-prune");
    let tool = scratch.tool(0);
    let mirror = mirror(&tool.places, "mac");
    let kept = mirror.join("u/a/lib.rlib");
    let staging = mirror.join(".staging-1-2");
    crate::testing::fill(&kept, 1);
    crate::testing::fill(&staging.join("u/a/half.rlib"), 1);
    crate::testing::age_all(&mirror, 48);
    let read = std::time::SystemTime::now() - std::time::Duration::from_secs(48 * 3600);
    std::fs::File::options()
        .write(true)
        .open(&kept)
        .unwrap()
        .set_times(
            std::fs::FileTimes::new()
                .set_accessed(read)
                .set_modified(read),
        )
        .unwrap();
    prune(&tool, crate::prune::Run::Real);
    assert!(kept.exists(), "the prune deleted a file of the mirror");
    assert!(
        !staging.exists(),
        "the prune kept an ended run's staging folder"
    );
}
