use super::*;
use crate::testing::{Scratch, age, fill};

#[test]
fn a_hard_link_and_a_clone_count_once() {
    let scratch = Scratch::new("usage");
    let links = scratch.dir.join("links");
    fill(&links.join("a"), 2048);
    std::fs::hard_link(links.join("a"), links.join("b")).unwrap();
    let measured = measure(&links).unwrap();
    assert!(
        (2048..2200).contains(&measured.kib),
        "hard links took {} KiB",
        measured.kib
    );

    let clones = scratch.dir.join("clones");
    fill(&clones.join("a"), 4096);
    let status = std::process::Command::new("cp")
        .arg("-c")
        .arg(clones.join("a"))
        .arg(clones.join("b"))
        .status()
        .unwrap();
    assert!(status.success());
    let measured = measure(&clones).unwrap();
    assert!(
        (4096..4300).contains(&measured.kib),
        "a clone took {} KiB",
        measured.kib
    );

    let both = measure_many(&[links.clone(), scratch.dir.join("missing"), clones.clone()]).unwrap();
    assert_eq!(both[1], Measure::default());
    assert!((2048..2200).contains(&both[0].kib) && (4096..4300).contains(&both[2].kib));
}

#[test]
fn the_newest_write_is_found_at_any_depth() {
    let scratch = Scratch::new("newest");
    let deep = scratch.dir.join("folder/a/b/c/file");
    fill(&deep, 1);
    for path in ["folder/a/b/c", "folder/a/b", "folder/a", "folder"] {
        age(&scratch.dir.join(path), 48);
    }
    age(&deep, 1);
    let newest = measure(&scratch.dir.join("folder"))
        .unwrap()
        .newest
        .unwrap();
    let file_time = std::fs::metadata(&deep).unwrap().mtime();
    assert_eq!(newest, file_time);
}

/// Every entry under <root> by `lstat`, keyed by path.
fn lstat_entries(root: &Path) -> std::collections::BTreeMap<PathBuf, Entry> {
    let mut found = std::collections::BTreeMap::new();
    let mut folders = vec![root.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for child in std::fs::read_dir(&folder).unwrap() {
            let path = child.unwrap().path();
            let entry = Entry::of(&std::fs::symlink_metadata(&path).unwrap());
            if entry.is_dir() {
                folders.push(path.clone());
            }
            found.insert(path, entry);
        }
    }
    found
}

#[test]
fn the_bulk_walk_reads_what_lstat_reads() {
    let scratch = Scratch::new("bulk");
    let root = scratch.dir.join("tree");
    fill(&root.join("small"), 10);
    fill(&root.join("empty"), 0);
    fill(&root.join("big"), 4);
    fill(&root.join("deep/er/file"), 5);
    std::fs::create_dir_all(root.join("empty folder")).unwrap();
    std::fs::hard_link(root.join("small"), root.join("deep/link")).unwrap();
    std::os::unix::fs::symlink("small", root.join("symlink")).unwrap();
    std::os::unix::fs::symlink("deep", root.join("folder symlink")).unwrap();
    std::os::unix::fs::symlink("missing", root.join("broken symlink")).unwrap();
    fill(&root.join("name with spaces and é"), 100);
    for n in 0..2000 {
        fill(&root.join(format!("many/file-{n}")), 1);
    }
    let status = std::process::Command::new("cp")
        .arg("-c")
        .arg(root.join("big"))
        .arg(root.join("clone of big"))
        .status()
        .unwrap();
    assert!(status.success());

    let found = Mutex::new(std::collections::BTreeMap::new());
    walk(
        &root,
        std::fs::metadata(&root).unwrap().dev(),
        4,
        &|path, entry| {
            found.lock().unwrap().insert(path.to_path_buf(), *entry);
        },
    )
    .unwrap();
    let found = found.into_inner().unwrap();
    let expected = lstat_entries(&root);
    assert_eq!(found.len(), expected.len());
    for (path, entry) in &expected {
        assert_eq!(found.get(path), Some(entry), "{}", path.display());
    }
}

#[test]
fn the_walks_workers_run_in_the_calling_threads_class() {
    let scratch = Scratch::new("background");
    for n in 0..8 {
        fill(&scratch.dir.join(format!("folder-{n}/file")), 1);
    }
    let dev = std::fs::metadata(&scratch.dir).unwrap().dev();
    // Each pair of visits to a file waits for each other, so two threads
    // visit at once.
    let pair = std::sync::Barrier::new(2);
    let visits = Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        scope.spawn(|| {
            run_in_background().unwrap();
            walk(&scratch.dir, dev, 4, &|path, _| {
                if path.ends_with("file") {
                    pair.wait();
                    visits
                        .lock()
                        .unwrap()
                        .push((std::thread::current().id(), current_class().unwrap() as u32));
                }
            })
            .unwrap();
        });
    });
    let visits = visits.into_inner().unwrap();
    assert_eq!(visits.len(), 8);
    assert!(
        visits
            .iter()
            .all(|(_, class)| *class == libc::qos_class_t::QOS_CLASS_BACKGROUND as u32)
    );
    let threads: std::collections::HashSet<_> = visits.iter().map(|(thread, _)| *thread).collect();
    assert!(threads.len() >= 2);
}
