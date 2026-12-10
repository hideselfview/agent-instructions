use super::*;
use crate::testing::Scratch;

const HOST: &str = "aarch64-apple-darwin";

/// An environment that holds <set> and nothing else.
fn env_of(set: &[(&str, &str)]) -> impl Fn(&str) -> Option<OsString> + use<> {
    let set: Vec<(String, OsString)> = set
        .iter()
        .map(|(name, value)| (name.to_string(), OsString::from(value)))
        .collect();
    move |name| {
        set.iter()
            .find(|(set, _)| set == name)
            .map(|(_, value)| value.clone())
    }
}

const ANDROID: &str = "aarch64-linux-android";

/// Every variable of the C compiler that the cc crate reads for the Android
/// target, in its order, with the value each names.
const ALL: [(&str, &str); 4] = [
    ("CC_aarch64-linux-android", "/a"),
    ("CC_aarch64_linux_android", "/b"),
    ("TARGET_CC", "/c"),
    ("CC", "/d"),
];

fn pick(kind: usize, target: &str, set: &[(&str, &str)]) -> Option<String> {
    compiler(&KINDS[kind], target, HOST, &env_of(set))
}

/// With no variable set, the compiler is the cc crate's default for the
/// target: `cc` and `c++` for the host's, `clang` and `clang++` for iOS's,
/// and none of builds' for a target the cc crate searches for.
#[test]
fn with_no_variable_the_compiler_is_the_cc_crates_default() {
    assert_eq!(pick(0, HOST, &[]).as_deref(), Some("cc"));
    assert_eq!(pick(1, HOST, &[]).as_deref(), Some("c++"));
    assert_eq!(pick(0, "aarch64-apple-ios", &[]).as_deref(), Some("clang"));
    assert_eq!(
        pick(1, "aarch64-apple-ios-sim", &[]).as_deref(),
        Some("clang++")
    );
    assert_eq!(pick(0, ANDROID, &[]), None);
}

#[test]
fn the_target_variable_comes_first() {
    assert_eq!(pick(0, ANDROID, &ALL).as_deref(), Some("/a"));
}

#[test]
fn the_target_variable_with_underscores_comes_second() {
    assert_eq!(pick(0, ANDROID, &ALL[1..]).as_deref(), Some("/b"));
}

#[test]
fn the_build_kinds_variable_comes_third() {
    assert_eq!(pick(0, ANDROID, &ALL[2..]).as_deref(), Some("/c"));
    assert_eq!(
        pick(
            0,
            HOST,
            &[("TARGET_CC", "/c"), ("HOST_CC", "/h"), ("CC", "/d")]
        )
        .as_deref(),
        Some("/h"),
        "the host's own target reads HOST_CC"
    );
}

#[test]
fn the_plain_variable_comes_last_and_names_only_its_language() {
    assert_eq!(pick(0, ANDROID, &ALL[3..]).as_deref(), Some("/d"));
    assert_eq!(pick(1, ANDROID, &ALL[3..]), None);
}

/// A value is trimmed, and an empty one stands for the cc crate's default,
/// whatever the variables after it name, as in the cc crate.
#[test]
fn a_value_is_trimmed_and_an_empty_one_gives_the_default() {
    assert_eq!(
        pick(0, HOST, &[("CC", " clang -w ")]).as_deref(),
        Some("clang -w")
    );
    assert_eq!(
        pick(0, HOST, &[("HOST_CC", " "), ("CC", "/d")]).as_deref(),
        Some("cc")
    );
    assert_eq!(pick(0, ANDROID, &[("TARGET_CC", ""), ("CC", "/d")]), None);
}

/// The script has the compiler's file name, which follows a wrapper the cc
/// crate knows.
#[test]
fn the_script_is_named_for_the_compiler_after_a_wrapper() {
    let named = |value: &str, custom: Option<&str>| compiler_name(&words(value), custom).unwrap();
    assert_eq!(named("/ndk/bin/clang-21 -w", None), "clang-21");
    assert_eq!(named("/usr/bin/sccache /usr/bin/clang", None), "clang");
    assert_eq!(named("sccache", None), "sccache");
    assert_eq!(named("mine clang++", None), "mine");
    assert_eq!(named("/opt/mine clang++", Some("mine")), "clang++");
}

#[test]
fn the_targets_are_the_hosts_and_each_named_one() {
    let args = |words: &[&str]| -> Vec<String> { words.iter().map(|w| w.to_string()).collect() };
    assert_eq!(targets(&args(&["build", "-p", "x"]), HOST), [HOST]);
    assert_eq!(
        targets(
            &args(&[
                "rustc",
                "--target",
                "aarch64-apple-ios",
                "--target=aarch64-apple-ios-sim",
                "--target",
                HOST
            ]),
            HOST
        ),
        [HOST, "aarch64-apple-ios", "aarch64-apple-ios-sim"]
    );
}

#[test]
fn a_value_is_one_path_when_a_file_has_it_and_else_its_words() {
    let scratch = Scratch::new("cc-wrapper-words");
    let spaced = scratch.dir.join("a folder").join("clang");
    std::fs::create_dir_all(spaced.parent().unwrap()).unwrap();
    std::fs::write(&spaced, "").unwrap();
    let spaced = spaced.to_string_lossy().into_owned();
    assert_eq!(words(&spaced), std::slice::from_ref(&spaced));
    assert_eq!(words("sccache  clang -w"), ["sccache", "clang", "-w"]);
}

/// Each target gets `CC_<target>` and `CXX_<target>` naming a script with
/// the compiler's file name; one compiler's script is the same file for
/// every target and every run.
#[test]
fn each_target_gets_a_script_named_for_its_compiler() {
    let scratch = Scratch::new("cc-wrapper-env");
    let home = scratch.dir.join("home");
    let ndk = "/ndk/bin/aarch64-linux-android28-clang";
    let caller = env_of(&[("CC_aarch64_linux_android", ndk)]);
    let targets = [HOST.to_string(), "aarch64-linux-android".to_string()];
    let variables = cargo_env(&home, &targets, HOST, &caller).unwrap();
    let names: Vec<&str> = variables.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(
        names,
        [
            "CC_aarch64-apple-darwin",
            "CXX_aarch64-apple-darwin",
            "CC_aarch64-linux-android"
        ],
        "the cc crate searches for the Android C++ compiler itself"
    );
    let file_names: Vec<String> = variables
        .iter()
        .map(|(_, path)| path.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    assert_eq!(file_names, ["cc", "c++", "aarch64-linux-android28-clang"]);
    for (_, path) in &variables {
        assert!(path.starts_with(home.join(FOLDER)), "{}", path.display());
    }
    let script = std::fs::read_to_string(&variables[2].1).unwrap();
    assert!(
        script.contains(&format!(
            "exec '{}' '{ndk}' \"$@\"",
            home.join(".local/bin/builds-cc").display()
        )),
        "{script}"
    );
    let again = cargo_env(&home, &targets, HOST, &caller).unwrap();
    assert_eq!(again, variables);
}

/// The script passes the compiler's words, then its own arguments, to the
/// wrapper, each as one argument.
#[test]
fn the_script_runs_the_wrapper_with_the_compilers_words_and_its_arguments() {
    let scratch = Scratch::new("cc-wrapper-script");
    let wrapper = scratch.dir.join("wrapper");
    crate::whole_file::write_executable(&wrapper, "#!/bin/sh\nprintf '%s\\n' \"$@\"\n").unwrap();
    let path = ensure(
        &scratch.dir.join("scripts"),
        &wrapper,
        &["/a b/clang".to_string(), "-w".to_string()],
        &OsString::from("clang"),
    )
    .unwrap();
    let output = std::process::Command::new(&path)
        .args(["-c", "it's.c"])
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "/a b/clang\n-w\n-c\nit's.c\n"
    );
}

/// How long a test waits for a compile to start or a token before it
/// fails.
const BOUND: std::time::Duration = std::time::Duration::from_secs(10);

/// A stand-in compiler that, compiling `<name>` (its first argument),
/// writes `<name>` to the FIFO `started` and then waits for a line on the
/// FIFO `go-<name>`, so a test knows when each compile starts and ends it.
struct StandIn {
    dir: PathBuf,
    program: PathBuf,
    started: std::sync::mpsc::Receiver<String>,
}

impl StandIn {
    fn new(scratch: &Scratch, names: &[&str]) -> StandIn {
        use std::io::BufRead;
        let dir = scratch.dir.clone();
        let started = dir.join("started");
        crate::testing::fifo(&started);
        for name in names {
            crate::testing::fifo(&dir.join(format!("go-{name}")));
        }
        let program = dir.join("cc");
        crate::whole_file::write_executable(
            &program,
            format!(
                "#!/bin/sh\necho \"$1\" > '{}'\nread line < '{}/go-'\"$1\"\n",
                started.display(),
                dir.display()
            ),
        )
        .unwrap();
        // Read and write, so the open waits for no writer and no stand-in's
        // close ends the reads.
        let pipe = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&started)
            .unwrap();
        let (send, receive) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for line in std::io::BufReader::new(pipe).lines() {
                if send.send(line.unwrap()).is_err() {
                    return;
                }
            }
        });
        StandIn {
            dir,
            program,
            started: receive,
        }
    }

    /// The arguments of the wrapper that compile <name>.
    fn args(&self, name: &str) -> Vec<OsString> {
        vec![self.program.clone().into_os_string(), name.into()]
    }

    /// The name of the next compile that starts.
    fn next_start(&self) -> String {
        self.started.recv_timeout(BOUND).expect("a compile started")
    }

    /// Ends the compile of <name>.
    fn release(&self, name: &str) {
        std::fs::write(self.dir.join(format!("go-{name}")), "\n").unwrap();
    }
}

/// A compile holds a token of its job's pool while it runs and gives it
/// back when it ends: while the compile runs, the pool counts its one token
/// as the job's, and once the compile ends another process of the job gets
/// that token.
#[test]
fn a_compile_takes_a_token_of_the_pool_and_gives_it_back() {
    let scratch = Scratch::new("cc-wrapper-token");
    let stand_in = StandIn::new(&scratch, &["x"]);
    let pool = crate::testing::TokenPool::start_at(crate::testing::test_dir("cc-token"), 1);
    let job = crate::token_pool_job::Joined::join(&pool.dir, 1_000, "the job").unwrap();
    std::thread::scope(|scope| {
        let (args, fifo) = (stand_in.args("x"), job.fifo());
        let compile = scope.spawn(move || compile(&args, (&folders(), None), Some(fifo), false));
        assert_eq!(stand_in.next_start(), "x");
        let now = crate::token_pool_serve::jobs(&crate::token_pool::socket(&pool.dir))
            .unwrap()
            .unwrap();
        assert_eq!(now.jobs[0].tokens, 1, "{now:?}");
        stand_in.release("x");
        assert_eq!(compile.join().unwrap().unwrap(), 0);
    });
    let (send, receive) = std::sync::mpsc::channel();
    let fifo = job.fifo().to_path_buf();
    std::thread::spawn(move || {
        send.send(
            crate::token_request::take(&fifo, &crate::token_pool::Want::one())
                .unwrap()
                .is_some(),
        )
    });
    assert_eq!(receive.recv_timeout(BOUND), Ok(true), "the token came back");
}

/// A compile under a tool that holds a token takes none: it starts while
/// another process holds the pool's one token.
#[test]
fn a_compile_whose_caller_holds_a_token_takes_none() {
    let scratch = Scratch::new("cc-wrapper-held");
    let stand_in = StandIn::new(&scratch, &["x"]);
    let pool = crate::testing::TokenPool::start_at(crate::testing::test_dir("cc-held"), 1);
    let job = crate::token_pool_job::Joined::join(&pool.dir, 1_000, "a job").unwrap();
    let _held = crate::token_request::take(job.fifo(), &crate::token_pool::Want::one())
        .unwrap()
        .unwrap();
    std::thread::scope(|scope| {
        let (args, fifo) = (stand_in.args("x"), job.fifo());
        let compile = scope.spawn(move || compile(&args, (&folders(), None), Some(fifo), true));
        assert_eq!(stand_in.next_start(), "x");
        stand_in.release("x");
        assert_eq!(compile.join().unwrap().unwrap(), 0);
    });
}

/// A compile of a job with no pool socket beside its FIFO takes no token
/// and starts at once.
#[test]
fn a_compile_with_no_pool_takes_none() {
    let scratch = Scratch::new("cc-wrapper-no-pool");
    let stand_in = StandIn::new(&scratch, &["x"]);
    let fifo = scratch.dir.join("jobs").join("1.0");
    std::thread::scope(|scope| {
        let (args, fifo) = (stand_in.args("x"), &fifo);
        let compile = scope.spawn(move || compile(&args, (&folders(), None), Some(fifo), false));
        assert_eq!(stand_in.next_start(), "x");
        stand_in.release("x");
        assert_eq!(compile.join().unwrap().unwrap(), 0);
    });
}

/// The compiler runs with `BUILDS_TOKEN_HELD` set, and its exit code is the
/// wrapper's.
#[test]
fn the_compiler_runs_marked_as_holding_a_token_and_its_code_is_the_wrappers() {
    let scratch = Scratch::new("cc-wrapper-code");
    let program = scratch.dir.join("cc");
    crate::whole_file::write_executable(
        &program,
        format!(
            "#!/bin/sh\n[ \"${}\" = 1 ] && exit 3\nexit 4\n",
            crate::xcode_toolchain::HELD
        ),
    )
    .unwrap();
    assert_eq!(
        compile(&[program.into_os_string()], (&folders(), None), None, false).unwrap(),
        3
    );
}

/// The folders of a compile in a dependency's source folder of the checkout
/// `/Users/a/dev/demo-worktrees/side-1`.
fn folders() -> Folders {
    Folders {
        folder: PathBuf::from("/Users/a/.cargo/registry/src/index/x-1.0"),
        checkout: Some(PathBuf::from("/Users/a/dev/demo-worktrees/side-1")),
        out_dir: Some(PathBuf::from(
            "/Users/a/dev/demo-worktrees/side-1/target/debug/build/x-1/out",
        )),
        cargo_home: PathBuf::from("/Users/a/.cargo"),
        home: PathBuf::from("/Users/a"),
    }
}

fn os(words: &[&str]) -> Vec<OsString> {
    words.iter().map(OsString::from).collect()
}

/// The program and arguments of <command>, and the value it sets for
/// <variable>.
fn ran(command: &std::process::Command, variable: &str) -> (Vec<OsString>, Option<OsString>) {
    let words = std::iter::once(command.get_program().to_os_string())
        .chain(command.get_args().map(OsStr::to_os_string))
        .collect();
    let set = command
        .get_envs()
        .find(|(name, _)| *name == OsStr::new(variable))
        .and_then(|(_, value)| value.map(OsStr::to_os_string));
    (words, set)
}

/// A compile to an object file runs through sccache, which strips the
/// folders from its key, and the compiler writes each folder as its mark,
/// the narrowest map last. The home folder holds the build script's output
/// folder, so neither it nor the checkout is stripped.
#[test]
fn a_compile_to_an_object_file_runs_through_sccache_with_its_folders_mapped() {
    let command = command(
        &os(&["/usr/bin/cc", "-c", "src/x.c", "-o", "/o/x.o"]),
        &folders(),
        None,
    )
    .unwrap();
    assert_eq!(
        ran(&command, "SCCACHE_BASEDIRS"),
        (
            os(&[
                "sccache",
                "/usr/bin/cc",
                "-c",
                "src/x.c",
                "-o",
                "/o/x.o",
                "-ffile-prefix-map=/Users/a/.cargo=/cargo",
                "-ffile-prefix-map=/Users/a/.cargo/registry/src/index/x-1.0=.",
            ]),
            Some(OsString::from(
                "/Users/a/.cargo:/Users/a/.cargo/registry/src/index/x-1.0"
            ))
        )
    );
    assert_eq!(
        ran(&command, crate::xcode_toolchain::HELD).1,
        Some(OsString::from("1"))
    );
}

/// A workspace crate's build script compiles in the checkout, so its folder
/// stays in its key; a compile outside a build script and outside `builds
/// cargo` strips each folder.
#[test]
fn a_folder_in_the_checkout_is_never_stripped() {
    let in_checkout = Folders {
        folder: PathBuf::from("/Users/a/dev/demo-worktrees/side-1/crates/c"),
        ..folders()
    };
    assert_eq!(in_checkout.basedirs(), OsString::from("/Users/a/.cargo"));
    let outside = Folders {
        checkout: None,
        out_dir: None,
        ..folders()
    };
    assert_eq!(
        outside.basedirs(),
        OsString::from("/Users/a:/Users/a/.cargo:/Users/a/.cargo/registry/src/index/x-1.0")
    );
}

/// A call that compiles no object file, and a compiler whose words name a
/// wrapper already, run as they are.
#[test]
fn a_link_and_a_wrapped_compiler_run_as_they_are() {
    let as_is = |words: &[&str], custom: Option<&str>| {
        let command = command(&os(words), &folders(), custom).unwrap();
        assert_eq!(
            ran(&command, "SCCACHE_BASEDIRS"),
            (os(words), None),
            "{words:?}"
        );
    };
    as_is(&["/usr/bin/cc", "x.o", "-o", "x"], None);
    as_is(&["/usr/bin/cc", "--version"], None);
    as_is(&["ccache", "cc", "-c", "x.c"], None);
    as_is(&["/opt/bin/mine", "cc", "-c", "x.c"], Some("mine"));
}
