use super::*;
use crate::testing::Scratch;

fn words(text: &str) -> Vec<OsString> {
    text.split(' ').map(OsString::from).collect()
}

fn version(version: &'static str) -> impl Fn(&str) -> Option<OsString> {
    move |name: &str| (name == "CARGO_PKG_VERSION").then(|| OsString::from(version))
}

fn compile(host: &str, ms: u64, out_bytes: u64) -> Compile {
    Compile {
        key: "k".to_string(),
        at_ms: 1,
        host: host.to_string(),
        ms,
        out_bytes,
        sent_bytes: None,
    }
}

/// The key follows what the compile's time depends on, and not the paths
/// or the hash cargo gives the build.
#[test]
fn the_key_names_the_crate_and_what_it_compiles() {
    let lib = "rustc --crate-name x --crate-type lib --emit=dep-info,metadata,link -C opt-level=0";
    let key = |args: &str, v| Key::of(&words(args), &version(v)).unwrap();
    assert_eq!(
        key(lib, "1.0.0").text(),
        "x 1.0.0 lib dep-info,metadata,link opt-level=0"
    );
    assert_eq!(
        key(lib, "1.0.0"),
        key(
            &format!("{lib} --out-dir /a/out -C extra-filename=-abc src/lib.rs"),
            "1.0.0"
        )
    );
    assert_ne!(key(lib, "1.0.0"), key(lib, "2.0.0"), "another version");
    assert_ne!(key(lib, "1.0.0"), key(&format!("{lib} --test"), "1.0.0"));
    assert_ne!(
        key(lib, "1.0.0"),
        key(&lib.replace("opt-level=0", "opt-level=3"), "1.0.0")
    );
    assert_ne!(
        key(lib, "1.0.0"),
        key(
            &lib.replace("dep-info,metadata,link", "dep-info,metadata"),
            "1.0.0"
        ),
        "a check emits less"
    );
    assert_eq!(Key::of(&words("rustc -vV"), &version("1")), None);
}

/// A key's file keeps its last compiles, the oldest first.
#[test]
fn the_records_keep_the_last_compiles() {
    let scratch = Scratch::new("compile-record-keep");
    let key = Key("x 1 lib link opt-level=0".to_string());
    assert!(read(&scratch.dir, &key).unwrap().is_empty());
    for ms in 0..(KEPT as u64 + 3) {
        add(&scratch.dir, &key, &compile("local", ms, 10)).unwrap();
    }
    let kept = read(&scratch.dir, &key).unwrap();
    assert_eq!(kept.len(), KEPT);
    assert_eq!(kept[0].ms, 3);
    assert_eq!(kept[KEPT - 1].ms, KEPT as u64 + 2);
}

/// An estimate is the median of the host's last `ESTIMATED_FROM` compiles,
/// so one fast or slow compile does not move it.
#[test]
fn the_estimate_is_the_median_of_the_hosts_last_compiles() {
    let compiles = [
        compile("local", 100_000, 1),
        compile("local", 9_000, 5),
        compile("m1", 1, 1),
        compile("local", 10_000, 4),
        compile("local", 50, 1),
        compile("local", 11_000, 6),
        compile("local", 12_000, 7),
    ];
    assert_eq!(
        estimate(&compiles, "local"),
        Some(Estimate {
            ms: 10_000,
            out_bytes: 5
        }),
        "the oldest is past the last five, and the cache hit of 50 ms does not decide"
    );
    assert_eq!(
        estimate(&compiles, "m1"),
        Some(Estimate {
            ms: 1,
            out_bytes: 1
        })
    );
    assert_eq!(estimate(&compiles, "other"), None);
}
