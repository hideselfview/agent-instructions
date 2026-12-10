use super::*;
use crate::testing::Scratch;

/// A lock key that holds no source.
fn lock() -> Key {
    Key {
        text: "lock".to_string(),
        sources: BTreeSet::new(),
    }
}

/// A toolchain whose `bin/rustc` and `lib/librustc_driver-1.dylib` exist,
/// for the compiler's identity.
fn toolchain(scratch: &Scratch) -> PathBuf {
    let toolchain = scratch.dir.join("toolchain");
    std::fs::create_dir_all(toolchain.join("bin")).unwrap();
    std::fs::create_dir_all(toolchain.join("lib")).unwrap();
    std::fs::write(toolchain.join("bin/rustc"), "rustc").unwrap();
    std::fs::write(toolchain.join("lib/librustc_driver-1.dylib"), "driver").unwrap();
    toolchain.join("bin/rustc")
}

/// A checkout at <name> whose crate `x` has the source <source>, with an
/// empty `target/debug/deps`.
fn checkout(scratch: &Scratch, name: &str, source: &str) -> PathBuf {
    let folder = scratch.dir.join(name);
    std::fs::create_dir_all(folder.join("src")).unwrap();
    std::fs::create_dir_all(folder.join("target/debug/deps")).unwrap();
    std::fs::write(folder.join("src/lib.rs"), source).unwrap();
    folder
}

fn args(rustc: &Path, folder: &Path) -> Vec<OsString> {
    let out = folder.join("target/debug/deps");
    [
        rustc.to_str().unwrap(),
        "--crate-name",
        "x",
        "src/lib.rs",
        "--crate-type",
        "lib",
        "--emit=dep-info,metadata,link",
        "-C",
        "extra-filename=-abc",
        "--out-dir",
        out.to_str().unwrap(),
    ]
    .iter()
    .map(OsString::from)
    .collect()
}

fn env(pairs: &[(&str, &str)]) -> Vec<(OsString, OsString)> {
    pairs
        .iter()
        .map(|(name, value)| (OsString::from(name), OsString::from(value)))
        .collect()
}

/// The compile of `x` in <folder>, with the lock key `lock()` and <vars>.
fn compile_in(store: &Path, rustc: &Path, folder: &Path, vars: &[(&str, &str)]) -> Option<Compile> {
    Compile::of(
        store,
        &args(rustc, folder),
        &Roots::of(folder, None),
        None,
        &lock(),
        env(vars),
    )
}

/// Writes what rustc writes for `x` in <folder>: its rmeta, its rlib and a
/// dep-info file that names the folder and the variable `READ`.
fn write_outputs(folder: &Path) {
    let out = folder.join("target/debug/deps");
    std::fs::write(out.join("libx-abc.rmeta"), vec![3u8; 70_000]).unwrap();
    std::fs::write(out.join("libx-abc.rlib"), vec![4u8; 90_000]).unwrap();
    let f = folder.display();
    std::fs::write(
        out.join("x-abc.d"),
        format!(
            "{f}/target/debug/deps/x-abc.d: src/lib.rs\n\n\
             {f}/target/debug/deps/libx-abc.rlib: src/lib.rs\n\n\
             src/lib.rs:\n\n# env-dep:READ={f}/out\n"
        ),
    )
    .unwrap();
}

fn printed(folder: &Path) -> Printed {
    Printed {
        stdout: Vec::new(),
        stderr: format!(
            "{{\"artifact\":\"{}/target/debug/deps/libx-abc.rmeta\",\"emit\":\"metadata\"}}\nwarning: x\n",
            folder.display()
        )
        .into_bytes(),
    }
}

#[test]
fn a_recorded_compile_answers_the_same_compile_in_another_checkout() {
    use std::os::unix::fs::MetadataExt;
    let scratch = Scratch::new("compile-hits-other-checkout");
    let (store, rustc) = (scratch.dir.join("store"), toolchain(&scratch));
    let (one, two) = (
        checkout(&scratch, "one", "pub fn f() {}"),
        checkout(&scratch, "two", "pub fn f() {}"),
    );
    let read_one = one.join("out");
    let first = compile_in(
        &store,
        &rustc,
        &one,
        &[
            ("CARGO_PKG_NAME", "x"),
            ("READ", read_one.to_str().unwrap()),
        ],
    )
    .unwrap();
    assert_eq!(first.place(), None, "an empty store answers nothing");
    write_outputs(&one);
    first.record(&printed(&one));

    let read_two = two.join("out");
    let second = compile_in(
        &store,
        &rustc,
        &two,
        &[
            ("CARGO_PKG_NAME", "x"),
            ("READ", read_two.to_str().unwrap()),
        ],
    )
    .unwrap();
    let before = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    assert_eq!(second.place(), Some(printed(&two)));
    let (out_one, out_two) = (one.join("target/debug/deps"), two.join("target/debug/deps"));
    for name in ["libx-abc.rmeta", "libx-abc.rlib"] {
        assert_eq!(
            std::fs::read(out_two.join(name)).unwrap(),
            std::fs::read(out_one.join(name)).unwrap(),
            "{name} has the compile's bytes"
        );
        assert!(
            std::fs::metadata(out_two.join(name)).unwrap().mtime() >= before,
            "{name} has the time of its placement"
        );
    }
    let dep_info = std::fs::read_to_string(out_two.join("x-abc.d")).unwrap();
    assert!(
        dep_info.starts_with(&format!("{}/target/debug/deps/x-abc.d:", two.display())),
        "the dep-info file names its own checkout: {dep_info}"
    );
    assert!(dep_info.ends_with(&format!("# env-dep:READ={}/out\n", two.display())));
    assert_eq!(
        capped_store::entries_in(&out_two).unwrap().len(),
        3,
        "no hidden file stays beside the outputs"
    );
}

#[test]
fn a_record_holds_only_the_sources_whose_bytes_the_key_lacks() {
    let scratch = Scratch::new("compile-hits-keyed");
    let (store, rustc) = (scratch.dir.join("store"), toolchain(&scratch));
    let folder = checkout(&scratch, "one", "");
    std::fs::write(folder.join("shared.rs"), "").unwrap();
    let out = folder.join("target/debug/deps");
    std::fs::write(out.join("libx-abc.rmeta"), "m").unwrap();
    std::fs::write(out.join("libx-abc.rlib"), "r").unwrap();
    std::fs::write(
        out.join("x-abc.d"),
        format!(
            "{}/x-abc.d: src/lib.rs src/../shared.rs\n\nsrc/lib.rs:\nsrc/../shared.rs:\n",
            out.display()
        ),
    )
    .unwrap();
    let key = Key {
        text: "lock".to_string(),
        sources: [folder.join("src/lib.rs")].into(),
    };
    let roots = Roots::of(&folder, None);
    Compile::of(
        &store,
        &args(&rustc, &folder),
        &roots,
        None,
        &key,
        Vec::new(),
    )
    .unwrap()
    .record(&Printed::default());
    let prefix = &capped_store::tops_in(&store).unwrap()[0].1;
    let key_folder = &capped_store::folders_in(prefix).unwrap()[0].1;
    let record = &capped_store::folders_in(key_folder).unwrap()[0].1;
    let record: Record =
        serde_json::from_slice(&std::fs::read(record.join(RECORD)).unwrap()).unwrap();
    let paths: Vec<&str> = record
        .sources
        .iter()
        .map(|(path, _)| path.as_str())
        .collect();
    assert_eq!(paths, ["src/../shared.rs"]);
}

#[test]
fn a_dependencys_compile_in_one_checkout_answers_it_in_another() {
    let scratch = Scratch::new("compile-hits-dependency");
    let (store, rustc) = (scratch.dir.join("store"), toolchain(&scratch));
    let source = scratch.dir.join("registry/x-1.0");
    std::fs::create_dir_all(source.join("src")).unwrap();
    std::fs::write(source.join("src/lib.rs"), "pub fn f() {}").unwrap();
    let compile = |checkout: &str| {
        let checkout = scratch.dir.join(checkout);
        let out = checkout.join("target/debug/build/x/1/out");
        std::fs::create_dir_all(&out).unwrap();
        let words: Vec<OsString> = [
            rustc.to_str().unwrap(),
            "--crate-name",
            "x",
            source.join("src/lib.rs").to_str().unwrap(),
            "--crate-type",
            "lib",
            "--emit=dep-info,metadata,link",
            "--out-dir",
            out.to_str().unwrap(),
        ]
        .iter()
        .map(OsString::from)
        .collect();
        let roots = Roots::of(&source, Some(&checkout));
        let compile = Compile::of(&store, &words, &roots, None, &lock(), Vec::new()).unwrap();
        (compile, out)
    };
    let (first, out_one) = compile("one");
    std::fs::write(out_one.join("libx.rmeta"), "m").unwrap();
    std::fs::write(out_one.join("libx.rlib"), "r").unwrap();
    let dep_info = |out: &Path| {
        format!(
            "{}/x.d: {s}/src/lib.rs\n\n{s}/src/lib.rs:\n",
            out.display(),
            s = source.display()
        )
    };
    std::fs::write(out_one.join("x.d"), dep_info(&out_one)).unwrap();
    first.record(&Printed::default());

    let (second, out_two) = compile("two");
    assert_eq!(second.place(), Some(Printed::default()));
    assert_eq!(std::fs::read(out_two.join("libx.rlib")).unwrap(), b"r");
    assert_eq!(
        std::fs::read_to_string(out_two.join("x.d")).unwrap(),
        dep_info(&out_two),
        "the dep-info file names the second checkout's target"
    );
}

/// A store with the compile of `x` in the checkout `one` recorded, the
/// toolchain's rustc and the checkout, whose compile read `READ` as
/// `<one>/out`.
fn recorded(scratch: &Scratch) -> (PathBuf, PathBuf, PathBuf) {
    let (store, rustc) = (scratch.dir.join("store"), toolchain(scratch));
    let one = checkout(scratch, "one", "pub fn f() {}");
    write_outputs(&one);
    let read = one.join("out");
    compile_in(&store, &rustc, &one, &[("READ", read.to_str().unwrap())])
        .unwrap()
        .record(&printed(&one));
    (store, rustc, one)
}

/// Whether the store answers the compile of `x` in <folder> with <vars>.
fn answered(store: &Path, rustc: &Path, folder: &Path, vars: &[(&str, &str)]) -> bool {
    compile_in(store, rustc, folder, vars)
        .unwrap()
        .place()
        .is_some()
}

#[test]
fn the_same_compile_again_is_answered() {
    let scratch = Scratch::new("compile-hits-again");
    let (store, rustc, one) = recorded(&scratch);
    let read = one.join("out");
    assert!(answered(
        &store,
        &rustc,
        &one,
        &[("READ", read.to_str().unwrap())]
    ));
}

#[test]
fn a_changed_source_is_not_answered() {
    let scratch = Scratch::new("compile-hits-source");
    let (store, rustc, one) = recorded(&scratch);
    std::fs::write(one.join("src/lib.rs"), "pub fn g() {}").unwrap();
    let read = one.join("out");
    assert!(!answered(
        &store,
        &rustc,
        &one,
        &[("READ", read.to_str().unwrap())]
    ));
}

#[test]
fn a_read_variable_of_another_value_is_not_answered() {
    let scratch = Scratch::new("compile-hits-read-variable");
    let (store, rustc, one) = recorded(&scratch);
    assert!(!answered(&store, &rustc, &one, &[("READ", "/elsewhere")]));
}

#[test]
fn a_cargo_variable_of_another_value_is_not_answered() {
    let scratch = Scratch::new("compile-hits-cargo-variable");
    let (store, rustc, one) = recorded(&scratch);
    let read = one.join("out");
    let vars = [
        ("READ", read.to_str().unwrap()),
        ("CARGO_PKG_VERSION", "2.0.0"),
    ];
    assert!(!answered(&store, &rustc, &one, &vars));
}

#[test]
fn another_compiler_is_not_answered() {
    let scratch = Scratch::new("compile-hits-compiler");
    let (store, rustc, one) = recorded(&scratch);
    std::fs::write(&rustc, "another rustc").unwrap();
    let read = one.join("out");
    assert!(!answered(
        &store,
        &rustc,
        &one,
        &[("READ", read.to_str().unwrap())]
    ));
}

/// Whether the store answers the compile of `x` with its arguments changed
/// by <change>.
fn goes_through_the_store(name: &str, change: &dyn Fn(&mut Vec<OsString>)) -> bool {
    let scratch = Scratch::new(name);
    let (store, rustc) = (scratch.dir.join("store"), toolchain(&scratch));
    let folder = checkout(&scratch, "one", "");
    let mut words = args(&rustc, &folder);
    change(&mut words);
    Compile::of(
        &store,
        &words,
        &Roots::of(&folder, None),
        None,
        &lock(),
        Vec::new(),
    )
    .is_some()
}

#[test]
fn a_library_compile_of_rustc_goes_through_the_store() {
    assert!(goes_through_the_store("compile-hits-library", &|_| {}));
}

#[test]
fn a_compile_of_another_compiler_does_not_go_through_the_store() {
    assert!(!goes_through_the_store("compile-hits-clippy", &|words| {
        words[0] = "/t/bin/clippy-driver".into()
    }));
}

#[test]
fn a_compiler_named_with_no_folder_does_not_go_through_the_store() {
    assert!(!goes_through_the_store("compile-hits-bare", &|words| {
        words[0] = "rustc".into()
    }));
}

#[test]
fn a_proc_macro_does_not_go_through_the_store() {
    assert!(!goes_through_the_store(
        "compile-hits-proc-macro",
        &|words| { words[5] = "proc-macro".into() }
    ));
}

#[test]
fn a_compile_with_no_dep_info_does_not_go_through_the_store() {
    assert!(!goes_through_the_store(
        "compile-hits-no-dep-info",
        &|words| { words[6] = "--emit=metadata,link".into() }
    ));
}

#[test]
fn a_compile_that_emits_more_does_not_go_through_the_store() {
    assert!(!goes_through_the_store("compile-hits-asm", &|words| {
        words[6] = "--emit=dep-info,link,asm".into()
    }));
}

#[test]
fn an_incremental_compile_does_not_go_through_the_store() {
    assert!(!goes_through_the_store(
        "compile-hits-incremental",
        &|words| { words.extend(["-C".into(), "incremental=/i".into()]) }
    ));
}

#[test]
fn a_compile_whose_static_library_is_missing_does_not_go_through_the_store() {
    assert!(!goes_through_the_store(
        "compile-hits-missing-static",
        &|words| { words.extend(["-l".into(), "static=missing".into()]) }
    ));
}

#[test]
fn a_compile_in_a_folder_with_a_space_does_not_go_through_the_store() {
    let scratch = Scratch::new("compile-hits-space");
    let (store, rustc) = (scratch.dir.join("store"), toolchain(&scratch));
    let spaced = checkout(&scratch, "with space", "");
    let words = args(&rustc, &spaced);
    let roots = Roots::of(&spaced, None);
    assert!(Compile::of(&store, &words, &roots, None, &lock(), Vec::new()).is_none());
}

#[test]
fn a_bundled_static_library_is_part_of_the_key() {
    let scratch = Scratch::new("compile-hits-static");
    let (store, rustc) = (scratch.dir.join("store"), toolchain(&scratch));
    let folder = checkout(&scratch, "one", "");
    let native = folder.join("target/debug/build/x/out");
    std::fs::create_dir_all(&native).unwrap();
    let key = |bytes: &str| {
        std::fs::write(native.join("libs.a"), bytes).unwrap();
        let mut words = args(&rustc, &folder);
        words.extend([
            "-l".into(),
            "static=s".into(),
            "-L".into(),
            format!("native={}", native.display()).into(),
        ]);
        Compile::of(
            &store,
            &words,
            &Roots::of(&folder, None),
            None,
            &lock(),
            Vec::new(),
        )
        .unwrap()
        .key
    };
    assert_ne!(key("one"), key("two"));
}

#[test]
fn a_crate_that_reads_its_folder_is_answered_only_in_its_own_checkout() {
    let scratch = Scratch::new("compile-hits-verbatim");
    let (store, rustc) = (scratch.dir.join("store"), toolchain(&scratch));
    let (one, two) = (checkout(&scratch, "one", ""), checkout(&scratch, "two", ""));
    let compile = |folder: &Path| {
        let manifest = folder.to_str().unwrap();
        compile_in(&store, &rustc, folder, &[("CARGO_MANIFEST_DIR", manifest)]).unwrap()
    };
    let out = one.join("target/debug/deps");
    std::fs::write(out.join("libx-abc.rmeta"), "m").unwrap();
    std::fs::write(out.join("libx-abc.rlib"), "r").unwrap();
    std::fs::write(
        out.join("x-abc.d"),
        format!(
            "src/lib.rs:\n\n# env-dep:CARGO_MANIFEST_DIR={}\n",
            one.display()
        ),
    )
    .unwrap();
    compile(&one).record(&Printed::default());
    assert!(compile(&one).place().is_some());
    assert_eq!(compile(&two).place(), None);
}

/// A crate that keeps `env!("OUT_DIR")` as a string would hold another
/// checkout's path in a hit, so a record answers it only in its own checkout.
#[test]
fn a_crate_that_reads_its_out_dir_is_answered_only_in_its_own_checkout() {
    let scratch = Scratch::new("compile-hits-out-dir");
    let (store, rustc) = (scratch.dir.join("store"), toolchain(&scratch));
    let (one, two) = (checkout(&scratch, "one", ""), checkout(&scratch, "two", ""));
    let out_dir = |folder: &Path| {
        folder
            .join("target/debug/build/x-1/out")
            .display()
            .to_string()
    };
    let compile = |folder: &Path| {
        compile_in(&store, &rustc, folder, &[("OUT_DIR", &out_dir(folder))]).unwrap()
    };
    let out = one.join("target/debug/deps");
    std::fs::write(out.join("libx-abc.rmeta"), "m").unwrap();
    std::fs::write(out.join("libx-abc.rlib"), "r").unwrap();
    std::fs::write(
        out.join("x-abc.d"),
        format!("src/lib.rs:\n\n# env-dep:OUT_DIR={}\n", out_dir(&one)),
    )
    .unwrap();
    compile(&one).record(&Printed::default());
    assert!(compile(&one).place().is_some());
    assert_eq!(compile(&two).place(), None);
}

#[test]
fn a_record_that_lost_its_compile_json_fails_its_placement() {
    let scratch = Scratch::new("compile-hits-damaged");
    let (store, rustc) = (scratch.dir.join("store"), toolchain(&scratch));
    let one = checkout(&scratch, "one", "");
    let out = one.join("target/debug/deps");
    std::fs::write(out.join("libx-abc.rmeta"), "m").unwrap();
    std::fs::write(out.join("libx-abc.rlib"), "r").unwrap();
    std::fs::write(out.join("x-abc.d"), "src/lib.rs:\n").unwrap();
    let compile = compile_in(&store, &rustc, &one, &[]).unwrap();
    compile.record(&Printed::default());
    let record = capped_store::folders_in(&compile.records()).unwrap()[0]
        .1
        .clone();
    std::fs::remove_file(record.join(RECORD)).unwrap();
    let failed = compile.try_place().unwrap_err().text();
    assert!(failed.contains("has no compile.json"), "{failed}");
}

#[test]
fn the_cap_deletes_the_least_recently_used_record_first() {
    let scratch = Scratch::new("compile-hits-prune");
    let tool = scratch.tool(1);
    let store = root(&tool.places);
    let rustc = toolchain(&scratch);
    let records = |store: &Path| -> Vec<PathBuf> {
        let mut found = Vec::new();
        for (_, prefix) in capped_store::tops_in(store).unwrap() {
            for (_, key) in capped_store::folders_in(&prefix).unwrap() {
                found.extend(
                    capped_store::folders_in(&key)
                        .unwrap()
                        .into_iter()
                        .map(|(_, f)| f),
                );
            }
        }
        found
    };
    for (name, secs) in [("old", 1_000_000_000i64), ("new", 1_100_000_000)] {
        let folder = checkout(&scratch, name, name);
        write_outputs(&folder);
        let before = records(&store);
        compile_in(&store, &rustc, &folder, &[("CARGO_PKG_NAME", name)])
            .unwrap()
            .record(&printed(&folder));
        let made = records(&store)
            .into_iter()
            .find(|record| !before.contains(record))
            .unwrap();
        let file = std::fs::File::options()
            .write(true)
            .open(made.join(RECORD))
            .unwrap();
        file.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs as u64))
            .unwrap();
    }
    // Each record holds about 160 KiB.
    prune_to(&tool, Run::Real, 200).unwrap();
    let left = records(&store);
    assert_eq!(left.len(), 1);
    let record: Record =
        serde_json::from_slice(&std::fs::read(left[0].join(RECORD)).unwrap()).unwrap();
    let newer = clone_store::hash_file(&scratch.dir.join("new/src/lib.rs")).unwrap();
    assert_eq!(record.sources, [("src/lib.rs".to_string(), newer)]);
}

#[test]
fn a_compile_prints_as_it_runs_and_returns_what_it_printed() {
    let mut command = std::process::Command::new("/bin/sh");
    command.args(["-c", "printf out; printf err >&2; exit 3"]);
    let (status, printed) = run_printing(&mut command).unwrap();
    assert_eq!(status.code(), Some(3));
    assert_eq!(
        printed,
        Printed {
            stdout: b"out".to_vec(),
            stderr: b"err".to_vec(),
        }
    );
}
