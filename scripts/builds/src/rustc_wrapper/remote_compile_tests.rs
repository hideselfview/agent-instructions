use super::*;
use crate::testing::Scratch;

fn words(text: &str) -> Vec<OsString> {
    text.split(' ').map(OsString::from).collect()
}

/// A library's compile may go.
#[test]
fn a_librarys_compile_may_go() {
    assert_eq!(only_a_library(&words("rustc --crate-type lib")), Ok(()));
    assert_eq!(only_a_library(&words("rustc --crate-type=rlib")), Ok(()));
}

/// A binary links, so its compile stays.
#[test]
fn a_binarys_compile_stays() {
    assert!(only_a_library(&words("rustc --crate-type bin")).is_err());
}

/// A procedural macro links as a library this Mac loads, so its compile
/// stays.
#[test]
fn a_procedural_macros_compile_stays() {
    assert!(only_a_library(&words("rustc --crate-type proc-macro")).is_err());
}

/// A compile that names a linked kind among its crate types stays.
#[test]
fn a_compile_of_a_linked_kind_among_others_stays() {
    assert!(only_a_library(&words("rustc --crate-type lib,staticlib")).is_err());
}

/// Tests link, so their compile stays.
#[test]
fn a_test_compile_stays() {
    assert!(only_a_library(&words("rustc --crate-type lib --test")).is_err());
}

/// An incremental compile reads files only this Mac holds, so it stays.
#[test]
fn an_incremental_compile_stays() {
    assert!(only_a_library(&words("rustc --crate-type lib -C incremental=/t/i")).is_err());
}

/// A source that names its crate's folder keeps the compile here, unless it
/// names it only to include a file.
#[test]
fn a_source_that_names_its_folder_stays() {
    let scratch = Scratch::new("remote-compile-folder");
    let file = scratch.dir.join("lib.rs");
    std::fs::write(
        &file,
        "const SQL: &str = include_str!(concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/x.sql\"));",
    )
    .unwrap();
    assert_eq!(names_its_folder(&file).unwrap(), None);
    std::fs::write(&file, "const DIR: &str = env!(\"CARGO_MANIFEST_DIR\");").unwrap();
    assert!(names_its_folder(&file).unwrap().is_some());
}

/// A source that keeps its build script's output folder as a string keeps
/// the compile here; one that only includes a file from there goes.
#[test]
fn a_source_that_names_its_out_dir_stays() {
    let scratch = Scratch::new("remote-compile-out-dir");
    let file = scratch.dir.join("lib.rs");
    std::fs::write(
        &file,
        "include!(concat!(env!(\"OUT_DIR\"), \"/bindings.rs\"));",
    )
    .unwrap();
    assert_eq!(names_its_folder(&file).unwrap(), None);
    std::fs::write(&file, "pub static OUT: &str = env!(\"OUT_DIR\");").unwrap();
    assert!(names_its_folder(&file).unwrap().is_some());
}

/// A crate in <scratch>'s checkout, `w`, whose last compile wrote its
/// dep-info, with a dependency's output folder: the rustc arguments and the
/// variables of its compile.
fn crate_layout(scratch: &Scratch) -> (PathBuf, Vec<OsString>, Vec<(String, OsString)>) {
    let folder = scratch.dir.join("w");
    let crate_dir = folder.join("x");
    let out = folder.join("target/debug/build/x/abc/out");
    let dep = folder.join("target/debug/build/d/def/out");
    let shared = folder.join("shared");
    for dir in [&crate_dir.join("src"), &out, &dep, &shared] {
        std::fs::create_dir_all(dir).unwrap();
    }
    std::fs::write(crate_dir.join("src/lib.rs"), "pub fn x() {}").unwrap();
    std::fs::write(crate_dir.join("Cargo.toml"), "").unwrap();
    // The crate's own target folder holds nothing it reads.
    std::fs::create_dir_all(crate_dir.join("target/debug")).unwrap();
    std::fs::write(crate_dir.join("target/debug/libx.rlib"), "").unwrap();
    std::fs::write(shared.join("table.sql"), "").unwrap();
    std::fs::write(
        out.join("x-abc.d"),
        format!(
            "{}/libx-abc.rmeta: x/src/lib.rs shared/table.sql shared/gone.sql\n",
            out.display()
        ),
    )
    .unwrap();
    for name in [
        "libd-def.rmeta",
        "libd-def.rlib",
        "d-def.d",
        "d-def.d.cgu.0.rcgu.o",
    ] {
        std::fs::write(dep.join(name), "").unwrap();
    }
    // What the last compile wrote is no input of the next.
    std::fs::write(out.join("libx-abc.rmeta"), "").unwrap();
    let args = vec![
        OsString::from("rustc"),
        "--crate-name".into(),
        "x".into(),
        "--crate-type".into(),
        "lib".into(),
        "x/src/lib.rs".into(),
        "--out-dir".into(),
        out.clone().into(),
        "-C".into(),
        "extra-filename=-abc".into(),
        "--extern".into(),
        format!("d={}", dep.join("libd-def.rmeta").display()).into(),
        "-L".into(),
        format!("dependency={}", dep.display()).into(),
    ];
    let env = vec![("CARGO_MANIFEST_DIR".to_string(), crate_dir.into_os_string())];
    (folder, args, env)
}

fn env_of(env: &[(String, OsString)]) -> impl Fn(&str) -> Option<OsString> + '_ {
    move |name: &str| {
        env.iter()
            .find(|(set, _)| set == name)
            .map(|(_, value)| value.clone())
    }
}

/// A compile reads its crate's folder, the files its last dep-info names
/// that are still there, other than what that compile wrote, and its
/// dependencies' metadata, and no rlib or object file.
#[test]
fn a_compile_reads_its_folder_its_dep_info_and_its_dependencies_metadata() {
    let scratch = Scratch::new("remote-compile-inputs");
    let (folder, args, env) = crate_layout(&scratch);
    let found = inputs(&args, &folder, &env_of(&env)).unwrap().unwrap();
    let dep = folder.join("target/debug/build/d/def/out");
    let mut expected = vec![
        folder.join("x/Cargo.toml"),
        folder.join("x/src/lib.rs"),
        folder.join("shared/table.sql"),
        dep.join("libd-def.rmeta"),
    ];
    expected.sort();
    assert_eq!(found, expected);
}

/// A dependency that cargo built with no metadata file, as a crate whose types
/// include a cdylib, gives its rlib; one with a metadata file gives that
/// alone.
#[test]
fn a_dependency_with_no_metadata_file_gives_its_rlib() {
    let scratch = Scratch::new("remote-compile-rlib");
    let (piped, whole) = (scratch.dir.join("piped"), scratch.dir.join("whole"));
    for (dir, names) in [
        (&piped, &["libp-1.rmeta", "libp-1.rlib", "p-1.d"][..]),
        (&whole, &["libw-2.rlib", "libw-2.dylib", "libw-2.a"][..]),
    ] {
        std::fs::create_dir_all(dir).unwrap();
        for name in names {
            std::fs::write(dir.join(name), "").unwrap();
        }
    }
    let mut found = Vec::new();
    libraries_in(&piped, &mut found).unwrap();
    libraries_in(&whole, &mut found).unwrap();
    found.sort();
    assert_eq!(
        found,
        [
            piped.join("libp-1.rmeta"),
            whole.join("libw-2.dylib"),
            whole.join("libw-2.rlib")
        ]
    );
}

/// A compile whose dependencies' libraries share its output folder, as in
/// cargo's layout of one `deps` folder, reads libraries builds cannot tell,
/// and it stays.
#[test]
fn a_compile_whose_libraries_share_its_folder_stays() {
    let scratch = Scratch::new("remote-compile-shared-deps");
    let (folder, mut args, env) = crate_layout(&scratch);
    let out = folder.join("target/debug/build/x/abc/out");
    args.extend(["-L".into(), format!("dependency={}", out.display()).into()]);
    assert!(inputs(&args, &folder, &env_of(&env)).unwrap().is_err());
}

/// A crate folder that builds cannot read fails the plan, since the files
/// the compile reads there are unknown.
#[test]
fn a_crate_folder_that_does_not_read_fails() {
    let scratch = Scratch::new("remote-compile-unreadable");
    let (folder, args, env) = crate_layout(&scratch);
    let src = folder.join("x/src");
    std::fs::set_permissions(&src, std::os::unix::fs::PermissionsExt::from_mode(0o000)).unwrap();
    let result = inputs(&args, &folder, &env_of(&env));
    std::fs::set_permissions(&src, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    assert!(result.is_err());
}

/// With no dep-info of an earlier compile, the files the compile reads
/// outside its folder are unknown, and it stays.
#[test]
fn a_compile_with_no_dep_info_stays() {
    let scratch = Scratch::new("remote-compile-no-dep-info");
    let (folder, args, env) = crate_layout(&scratch);
    std::fs::remove_file(folder.join("target/debug/build/x/abc/out/x-abc.d")).unwrap();
    assert!(inputs(&args, &folder, &env_of(&env)).unwrap().is_err());
}

fn offer() -> Offer {
    Offer {
        hosts: vec!["m1".to_string()],
        started_ms: 1,
        what: "builds cargo build".to_string(),
    }
}

fn record(host: &str, ms: u64) -> super::super::compile_record::Compile {
    super::super::compile_record::Compile {
        at_ms: 1,
        host: host.to_string(),
        ms,
        out_bytes: 1000,
        sent_bytes: None,
    }
}

/// A compile with no record here, or one too short for its move, stays.
#[test]
fn a_compile_goes_only_when_its_records_say_it_gains() {
    let scratch = Scratch::new("remote-compile-plan-stays");
    let (folder, args, env) = crate_layout(&scratch);
    let plan_of = |compiles: &[_]| plan(&args, &folder, &env_of(&env), &offer(), compiles).unwrap();
    assert!(plan_of(&[]).is_err(), "no record here");
    assert!(plan_of(&[record("m1", 60_000)]).is_err(), "no record here");
    assert!(plan_of(&[record("local", 300)]).is_err(), "under its move");
}

/// A compile that goes expects on a host what its compiles there took, and
/// before any did, its time here plus its move.
#[test]
fn a_compile_that_goes_expects_its_hosts_records() {
    let scratch = Scratch::new("remote-compile-plan-goes");
    let (folder, args, env) = crate_layout(&scratch);
    let plan_of = |compiles: &[_]| {
        plan(&args, &folder, &env_of(&env), &offer(), compiles)
            .unwrap()
            .unwrap()
    };
    let first = plan_of(&[record("local", 20_000)]);
    assert_eq!(first.here, Duration::from_secs(20));
    assert!(first.there[0] > Duration::from_secs(20));
    assert_eq!(first.inputs.len(), 4);
    let later = plan_of(&[record("local", 20_000), record("m1", 15_000)]);
    assert_eq!(later.there, [Duration::from_secs(15)]);
}

/// A compile there gets the variables cargo set, and none of this Mac's own.
#[test]
fn the_compile_there_gets_cargos_variables_only() {
    let env = [
        ("CARGO_PKG_NAME", "x"),
        ("OUT_DIR", "/v/out"),
        ("GIT_HASH", "abc"),
        ("HOME", "/Users/a"),
        ("PATH", "/bin"),
        ("BUILDS_TOKENS", "/v/fifo"),
        ("CARGO_MAKEFLAGS", "-j"),
        ("SSH_AUTH_SOCK", "/s"),
    ]
    .map(|(name, value)| (OsString::from(name), OsString::from(value)));
    assert_eq!(
        sent_variables(env.into_iter()).unwrap(),
        [
            ("CARGO_PKG_NAME", "x"),
            ("OUT_DIR", "/v/out"),
            ("GIT_HASH", "abc")
        ]
        .map(|(name, value)| (name.to_string(), value.to_string()))
    );
}
