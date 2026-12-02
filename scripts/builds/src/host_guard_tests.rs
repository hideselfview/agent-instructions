use std::os::unix::fs::PermissionsExt;
use std::sync::mpsc;

use super::*;
use crate::held_connection::HELD;
use crate::host::Host;
use crate::testing::Scratch;

/// A checkout laid out as a host lays out an app checkout: the side worktree
/// `<home>/dev/<repo>-worktrees/<name>` of the clone `<home>/dev/<repo>`, with
/// its build root `<volume>/<repo>/<name>`.
fn host_style_checkout(scratch: &Scratch, name: &str) -> std::path::PathBuf {
    let clone = scratch.dir.join("home/dev/demo");
    if !clone.exists() {
        crate::testing::repo(&clone, "target 1\n");
    }
    let worktree = scratch.dir.join("home/dev/demo-worktrees").join(name);
    crate::testing::git(
        &clone,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            name,
            &worktree.display().to_string(),
        ],
    );
    worktree
}

/// Writes what `hold` says to a channel.
struct Says(mpsc::Sender<Vec<u8>>);

impl std::io::Write for Says {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.send(bytes.to_vec()).unwrap();
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn a_host_style_checkout_has_its_guard_held_until_the_connection_ends() {
    use std::io::Write;
    use std::os::unix::net::UnixStream;

    let scratch = Scratch::new("host-guard-held");
    let places = scratch.places();
    let worktree = host_style_checkout(&scratch, "builds-android-5");
    let root = places.root.join("demo/builds-android-5");
    std::fs::create_dir_all(root.join("target")).unwrap();
    let (connection, host_end) = UnixStream::pair().unwrap();
    let (said, heard) = mpsc::channel();
    std::thread::scope(|scope| {
        let (places, worktree) = (&places, &worktree);
        let held = scope.spawn(move || {
            let mut input = host_end;
            hold(places, worktree, &mut input, &mut Says(said))
        });
        // `writeln!` writes the word and the newline separately.
        let mut said = Vec::new();
        while !said.ends_with(b"\n") {
            said.extend(heard.recv().unwrap());
        }
        assert_eq!(said, format!("{HELD}\n").into_bytes());
        assert!(matches!(
            crate::units::lock_guard_creating(&root.join("target")).unwrap(),
            crate::units::Guard::Busy
        ));
        // The connection ends.
        drop(connection);
        held.join().unwrap().unwrap();
    });
    assert!(matches!(
        crate::units::lock_guard_creating(&root.join("target")).unwrap(),
        crate::units::Guard::Held(_)
    ));
    let _ = std::io::stdout().flush();
}

#[test]
fn a_checkout_with_no_build_root_on_the_host_fails_the_hold_saying_where_it_looked() {
    let scratch = Scratch::new("host-guard-no-root");
    let places = scratch.places();
    let worktree = host_style_checkout(&scratch, "builds-ios-2");
    let (said, _heard) = mpsc::channel();
    let Err(error) = hold(
        &places,
        &worktree,
        &mut std::io::Cursor::new(Vec::<u8>::new()),
        &mut Says(said),
    ) else {
        panic!("a checkout with no build root has no guard to hold");
    };
    let text = error.text();
    assert!(
        text.contains("builds-ios-2") && text.contains("no build root"),
        "{text}"
    );
}

#[test]
fn a_folder_that_is_no_checkout_fails_the_hold_naming_it() {
    let scratch = Scratch::new("host-guard-no-checkout");
    let places = scratch.places();
    let (said, _heard) = mpsc::channel();
    let missing = scratch.dir.join("home/dev/demo-worktrees/builds-android-9");
    let Err(error) = hold(
        &places,
        &missing,
        &mut std::io::Cursor::new(Vec::<u8>::new()),
        &mut Says(said),
    ) else {
        panic!("no checkout, no guard");
    };
    let text = error.text();
    assert!(text.contains("builds-android-9"), "{text}");
}

#[test]
fn the_host_is_asked_to_hold_the_guard_of_the_checkout_in_its_folder() {
    let scratch = Scratch::new("host-guard-start");
    let home = scratch.dir.join("host-home");
    let ssh = crate::host::tests::fake_ssh(&scratch, &home);
    let bin = crate::links::bin(&home);
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::write(
        bin.join("builds"),
        "#!/bin/sh\necho \"$*\" >> \"$HOME/args\"\necho held\ncat >/dev/null\n",
    )
    .unwrap();
    std::fs::set_permissions(bin.join("builds"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let host = Host {
        name: "m1".to_string(),
        target: Some("u@m1".to_string()),
        cores: 10,
        speed: None,
        band: None,
    };
    let hold = start(&ssh, &host, "/Users/u/dev/demo-worktrees/builds-android-5").unwrap();
    let args = std::fs::read_to_string(home.join("args")).unwrap();
    assert_eq!(
        args.trim(),
        format!("{COMMAND} /Users/u/dev/demo-worktrees/builds-android-5")
    );
    drop(hold);
}
