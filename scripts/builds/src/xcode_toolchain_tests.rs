use super::*;
use crate::testing::Scratch;
use std::os::unix::fs::PermissionsExt;

/// A folder that looks like an Xcode's own toolchain: the four wrapped tools,
/// one other tool, and a lib folder.
fn real_toolchain(scratch: &Scratch, name: &str) -> PathBuf {
    let real = scratch.dir.join(name);
    std::fs::create_dir_all(real.join("usr/bin")).unwrap();
    std::fs::create_dir_all(real.join("usr/lib")).unwrap();
    std::fs::create_dir_all(real.join("Developer")).unwrap();
    for tool in ["swiftc", "swift-frontend", "clang", "ld", "tapi"] {
        std::fs::write(real.join("usr/bin").join(tool), "").unwrap();
    }
    real
}

#[test]
fn the_wrapped_tools_are_scripts_and_every_other_entry_links_to_the_real_toolchain() {
    let scratch = Scratch::new("xcode-toolchain-shape");
    let places = scratch.places();
    let real = real_toolchain(&scratch, "real.xctoolchain");
    let made = ensure(&places, &real, "Xcode 27.2\n", Path::new("/opt/builds")).unwrap();
    assert_eq!(
        made,
        places
            .home
            .join("Library/Developer/Toolchains/BuildsTokens.xctoolchain")
    );
    for tool in WRAPPED {
        let path = made.join("usr/bin").join(tool);
        assert!(!path.is_symlink() && path.is_file(), "{tool}");
        assert_ne!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o111,
            0
        );
    }
    let tapi = made.join("usr/bin/tapi");
    assert_eq!(
        std::fs::read_link(&tapi).unwrap(),
        real.join("usr/bin/tapi")
    );
    assert_eq!(
        std::fs::read_link(made.join("usr/lib")).unwrap(),
        real.join("usr/lib")
    );
    assert_eq!(
        std::fs::read_link(made.join("Developer")).unwrap(),
        real.join("Developer")
    );
    let plist = std::fs::read_to_string(made.join("ToolchainInfo.plist")).unwrap();
    assert!(plist.contains(IDENTIFIER), "{plist}");
}

#[test]
fn a_wrapper_runs_the_real_tool_under_a_token_and_a_tool_inside_it_takes_none() {
    let scratch = Scratch::new("xcode-toolchain-wrapper");
    let places = scratch.places();
    let real = real_toolchain(&scratch, "real.xctoolchain");
    // The stand-in for `builds token -- tool args`: records that it ran and
    // runs the tool, as the contract says.
    let builds = scratch.script(
        "builds",
        &format!(
            "echo \"builds $* held=$BUILDS_TOKEN_HELD\" >> {}/calls; shift 2; exec \"$@\"",
            scratch.dir.display()
        ),
    );
    std::fs::write(
        real.join("usr/bin/clang"),
        format!(
            "#!/bin/sh\necho \"clang $* held=$BUILDS_TOKEN_HELD\" >> {}/calls\n",
            scratch.dir.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(
        real.join("usr/bin/clang"),
        std::fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    let made = ensure(&places, &real, "Xcode 27.2\n", &builds).unwrap();
    let clang = made.join("usr/bin/clang");
    let run = |held: Option<&str>| {
        let mut command = std::process::Command::new(&clang);
        command
            .args(["-c", "a b.c"])
            .env_remove("BUILDS_TOKEN_HELD");
        if let Some(held) = held {
            command.env("BUILDS_TOKEN_HELD", held);
        }
        assert!(command.status().unwrap().success());
    };
    run(None);
    run(Some("1"));
    let calls = std::fs::read_to_string(scratch.dir.join("calls")).unwrap();
    let real_clang = real.join("usr/bin/clang");
    assert_eq!(
        calls,
        format!(
            "builds token -- {} -c a b.c held=1\nclang -c a b.c held=1\nclang -c a b.c held=1\n",
            real_clang.display()
        )
    );
}

/// The calls that a run of the wrapped `ld` with <args> makes, in a
/// toolchain whose stand-ins for `builds` and the real `ld` each record
/// their call.
fn ld_calls(name: &str, args: &[&str]) -> (String, PathBuf) {
    let scratch = Scratch::new(name);
    let places = scratch.places();
    let real = real_toolchain(&scratch, "real.xctoolchain");
    let calls = scratch.dir.join("calls");
    let builds = scratch.script(
        "builds",
        &format!(
            "echo \"builds $*\" >> {}; shift 2; exec \"$@\"",
            calls.display()
        ),
    );
    let real_ld = real.join("usr/bin/ld");
    std::fs::write(
        &real_ld,
        format!("#!/bin/sh\necho \"ld $*\" >> {}\n", calls.display()),
    )
    .unwrap();
    std::fs::set_permissions(&real_ld, std::fs::Permissions::from_mode(0o755)).unwrap();
    let made = ensure(&places, &real, "Xcode 27.2\n", &builds).unwrap();
    let status = std::process::Command::new(made.join("usr/bin/ld"))
        .args(args)
        .env_remove("BUILDS_TOKEN_HELD")
        .status()
        .unwrap();
    assert!(status.success());
    (std::fs::read_to_string(&calls).unwrap(), real_ld)
}

/// `ld -v` asks only for the version, and runs the real tool with no token.
#[test]
fn a_version_probe_takes_no_token() {
    assert_eq!(ld_calls("xcode-toolchain-probe-v", &["-v"]).0, "ld -v\n");
}

/// `ld -version_details`, which Xcode's build service runs, takes no token.
#[test]
fn a_version_details_probe_takes_no_token() {
    assert_eq!(
        ld_calls("xcode-toolchain-probe-details", &["-version_details"]).0,
        "ld -version_details\n"
    );
}

/// The same flag beside other arguments, as in `ld -v a.o`, links, and runs
/// under a token.
#[test]
fn a_probe_flag_beside_other_arguments_takes_a_token() {
    let (calls, real_ld) = ld_calls("xcode-toolchain-probe-link", &["-v", "a.o"]);
    assert_eq!(
        calls,
        format!("builds token -- {} -v a.o\nld -v a.o\n", real_ld.display())
    );
}

#[test]
fn a_toolchain_made_for_the_same_xcode_is_left_and_another_is_made_again() {
    let scratch = Scratch::new("xcode-toolchain-stamp");
    let places = scratch.places();
    let real = real_toolchain(&scratch, "real.xctoolchain");
    let builds = Path::new("/opt/builds");
    let made = ensure(&places, &real, "Xcode 27.2\n", builds).unwrap();
    let marker = made.join("marker");
    std::fs::write(&marker, "").unwrap();
    ensure(&places, &real, "Xcode 27.2\n", builds).unwrap();
    assert!(marker.exists(), "a current toolchain stays");
    std::fs::write(
        made.join(STAMP),
        format!("{}\n{}\nXcode 27.2\n", real.display(), builds.display()),
    )
    .unwrap();
    ensure(&places, &real, "Xcode 27.2\n", builds).unwrap();
    assert!(!marker.exists(), "wrappers of other text make it again");
    std::fs::write(&marker, "").unwrap();
    ensure(&places, &real, "Xcode 27.3\n", builds).unwrap();
    assert!(!marker.exists(), "a new Xcode version makes it again");
    let other = real_toolchain(&scratch, "other.xctoolchain");
    ensure(&places, &other, "Xcode 27.3\n", builds).unwrap();
    assert_eq!(
        std::fs::read_link(made.join("usr/bin/tapi")).unwrap(),
        other.join("usr/bin/tapi")
    );
    ensure(
        &places,
        &other,
        "Xcode 27.3\n",
        Path::new("/elsewhere/builds"),
    )
    .unwrap();
    let wrapper = std::fs::read_to_string(made.join("usr/bin/ld")).unwrap();
    assert!(
        wrapper.contains("'/elsewhere/builds' token --"),
        "{wrapper}"
    );
    let mut left: Vec<_> = std::fs::read_dir(places.home.join("Library/Developer"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    left.sort();
    assert_eq!(
        left,
        [".BuildsTokens.xctoolchain.lock", "Toolchains"],
        "no half-made toolchain stays"
    );
}

#[test]
fn builds_that_find_the_toolchain_stale_at_once_make_it_once_and_none_fails() {
    let scratch = Scratch::new("xcode-toolchain-at-once");
    let places = scratch.places();
    let real = real_toolchain(&scratch, "real.xctoolchain");
    let builds = Path::new("/opt/builds");
    // Each round has every call find the toolchain made for another Xcode.
    for round in 0..10 {
        let xcode = format!("Xcode 27.{round}\n");
        let start = std::sync::Barrier::new(8);
        let made: Vec<Result<PathBuf>> = std::thread::scope(|scope| {
            let calls: Vec<_> = (0..8)
                .map(|_| {
                    scope.spawn(|| {
                        start.wait();
                        ensure(&places, &real, &xcode, builds)
                    })
                })
                .collect();
            calls.into_iter().map(|call| call.join().unwrap()).collect()
        });
        for made in made {
            made.unwrap();
        }
        assert_eq!(
            std::fs::read_to_string(folder(&places).join(STAMP)).unwrap(),
            stamp(&real, &xcode, builds)
        );
    }
}
