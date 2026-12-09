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

#[test]
fn a_value_is_trimmed_and_an_empty_one_hides_the_variables_after_it() {
    assert_eq!(
        pick(0, HOST, &[("CC", " clang -w ")]).as_deref(),
        Some("clang -w")
    );
    assert_eq!(pick(0, HOST, &[("HOST_CC", ""), ("CC", "/d")]), None);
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

/// A stand-in for a compiler that appends `start <name>` to <log>, sleeps
/// a second, and appends `end <name>`, `<name>` being its first argument.
fn slow_compiler(scratch: &Scratch, log: &Path) -> PathBuf {
    let script = scratch.dir.join("slow-cc");
    crate::whole_file::write_executable(
        &script,
        format!(
            "#!/bin/sh\necho \"start $1\" >> '{log}'\nsleep 1\necho \"end $1\" >> '{log}'\n",
            log = log.display()
        ),
    )
    .unwrap();
    script
}

/// The lines the stand-in logged when it compiled `x` and `y` at once
/// through the wrapper, for the job whose FIFO is <fifo>, with <held>.
fn logged(scratch: &Scratch, fifo: Option<&Path>, held: bool) -> Vec<String> {
    let log = scratch.dir.join("log");
    let program = slow_compiler(scratch, &log);
    std::thread::scope(|scope| {
        for name in ["x", "y"] {
            let program = &program;
            scope.spawn(move || {
                let args = [program.as_os_str().to_owned(), OsString::from(name)];
                assert_eq!(compile(&args, fifo, held).unwrap(), 0);
            });
        }
    });
    std::fs::read_to_string(&log)
        .unwrap()
        .lines()
        .map(str::to_string)
        .collect()
}

/// With one token in the job's pool, two compiles run one after the other.
#[test]
fn a_compile_takes_a_token_of_the_pool_and_gives_it_back() {
    let scratch = Scratch::new("cc-wrapper-token");
    let pool = crate::testing::TokenPool::start_at(crate::testing::test_dir("cc-token"), 1);
    let job = crate::token_pool_job::Joined::join(&pool.dir, 1_000, "a job").unwrap();
    let lines = logged(&scratch, Some(job.fifo()), false);
    assert_eq!(lines.len(), 4, "{lines:?}");
    assert!(
        lines[0].starts_with("start") && lines[1].starts_with("end"),
        "the second compile waited for the first one's token: {lines:?}"
    );
}

/// Whether both compiles of <lines> started before either ended.
fn ran_at_once(lines: &[String]) -> bool {
    lines[0].starts_with("start") && lines[1].starts_with("start")
}

/// A compile under a tool that holds a token takes none and runs at once.
#[test]
fn a_compile_whose_caller_holds_a_token_takes_none() {
    let scratch = Scratch::new("cc-wrapper-held");
    let pool = crate::testing::TokenPool::start_at(crate::testing::test_dir("cc-held"), 1);
    let job = crate::token_pool_job::Joined::join(&pool.dir, 1_000, "a job").unwrap();
    let lines = logged(&scratch, Some(job.fifo()), true);
    assert!(ran_at_once(&lines), "{lines:?}");
}

/// A compile of a job with no pool socket beside its FIFO takes no token
/// and runs at once.
#[test]
fn a_compile_with_no_pool_takes_none() {
    let scratch = Scratch::new("cc-wrapper-no-pool");
    let fifo = scratch.dir.join("jobs").join("1.0");
    let lines = logged(&scratch, Some(&fifo), false);
    assert!(ran_at_once(&lines), "{lines:?}");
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
        compile(&[program.into_os_string()], None, false).unwrap(),
        3
    );
}
