use super::*;
use crate::testing::{git, repo};
use std::sync::mpsc;
use std::time::{Duration, Instant};

#[test]
fn the_checkout_stream_answers_while_git_reads_a_review_verdict() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    let (entered, reading) = mpsc::channel();
    std::thread::spawn(move || {
        let (socket, _) = listener.accept().unwrap();
        entered.send(socket).unwrap();
    });
    let s = server_with("http-pending-rules-review", |scratch, places| {
        let fake = crate::review::fakes::fake(&scratch.dir);
        let installed = crate::review::rules::installed_root(&places.home);
        std::fs::create_dir_all(installed.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(fake.root, installed).unwrap();
        crate::lists::fixtures::make_store(places, &["demo"]);
        let main = scratch.repo_path("demo");
        repo(&main, "");
        std::fs::write(main.join(".gitattributes"), "a.rs diff=dashboard\n").unwrap();
        std::fs::write(main.join("a.rs"), "const N: u32 = 1;\n").unwrap();
        git(&main, &["add", "--", ".gitattributes", "a.rs"]);
        git(&main, &["commit", "-qm", "Add a constant"]);
        git(&main, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
        let side = places.home.join("dev/demo-worktrees/side-2");
        git(
            &main,
            &["worktree", "add", "-qb", "work", side.to_str().unwrap()],
        );
        std::fs::write(side.join("a.rs"), "const N: u32 = 2;\n").unwrap();
        git(&side, &["commit", "-qam", "Change the constant"]);
        let checkout = crate::checkout::Checkout::find(side.to_str().unwrap()).unwrap();
        crate::setup::setup(&scratch.tool(0), &crate::testing::no_ssh(), &checkout).unwrap();

        // The real Git diff invokes the driver before it can return its text.
        let driver = scratch.script(
            "review-diff",
            &format!(
                r#"if [ ! -e '{}/finish-review-diff' ]; then
  /usr/bin/python3 -c '
import socket
with socket.create_connection(("127.0.0.1", {port}), timeout=10) as gate:
    assert gate.recv(1) == b"x"
'
  exit 1
fi
cat "$1""#,
                scratch.dir.display()
            ),
        );
        git(
            &side,
            &[
                "config",
                "diff.dashboard.textconv",
                &format!("'{}'", driver.display()),
            ],
        );
    });
    let host = format!("127.0.0.1:{}", s.port);
    let open = || {
        let mut stream = TcpStream::connect(&host).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        write!(stream, "GET /events HTTP/1.1\r\nHost: {host}\r\n\r\n").unwrap();
        BufReader::new(stream)
    };
    let wait_for = |events: &mut BufReader<TcpStream>, text: &str| {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let state = next_event(events, "state");
            if state.contains(text) {
                break;
            }
            assert!(Instant::now() < deadline, "{state}");
        }
    };
    let mut events = open();
    wait_for(&mut events, "Review status");
    let mut gate = reading.recv_timeout(Duration::from_secs(10)).unwrap();
    let state = next_event(&mut open(), "state");
    assert!(state.contains("Review status"), "{state}");
    std::fs::write(s.scratch.dir.join("finish-review-diff"), "").unwrap();
    gate.write_all(b"x").unwrap();
    wait_for(&mut events, "The daemon can't read the rules review");
    wait_for(&mut events, "Needs review");
}
