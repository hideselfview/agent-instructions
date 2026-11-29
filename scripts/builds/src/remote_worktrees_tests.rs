use super::*;
use crate::host::tests::fake_ssh;
use crate::testing::{Scratch, git, gone_pid};
use std::path::Path;

fn names(list: &[&str]) -> Vec<String> {
    list.iter().map(|name| name.to_string()).collect()
}

/// The time the tests judge at, in seconds since 1970.
const NOW: i64 = 1_800_000_000;

/// The age past which a free worktree is idle in these tests: 3 days.
const IDLE: Idle = Idle { now: NOW, days: 3 };

fn worktree(name: &str, claim: Claim) -> HostWorktree {
    HostWorktree {
        repo: "bae".to_string(),
        name: name.to_string(),
        claim,
        ended: Some(NOW - 3600),
    }
}

#[test]
fn reads_what_a_host_lists() {
    assert_eq!(
        parse_list(
            "worktree bae remote-3 - 1799996400\nworktree bae remote-side-2 41-17 1799996400\nworktree coven remote-1 ? -\nnoise\n"
        )
        .unwrap(),
        vec![
            worktree("remote-3", Claim::Free),
            worktree("remote-side-2", Claim::Job("41-17".to_string())),
            HostWorktree {
                repo: "coven".to_string(),
                name: "remote-1".to_string(),
                claim: Claim::Starting,
                ended: None,
            },
        ]
    );
    assert!(parse_list("worktree bae remote-3 -\n").is_err());
    assert!(parse_list("worktree bae remote-3 - soon\n").is_err());
}

/// A worktree belongs to a checkout when it is `remote-<checkout>` or one of
/// the `remote-<checkout>.<n>` that jobs take while another holds the first.
#[test]
fn a_worktree_belongs_to_the_checkout_it_is_named_after() {
    let here = names(&["bae", "side-1", "side-12"]);
    assert!(belongs("remote-bae", &here));
    assert!(belongs("remote-side-1", &here));
    assert!(belongs("remote-side-1.2", &here));
    assert!(belongs("remote-side-12", &here));
    assert!(!belongs("remote-side-2", &here));
    assert!(!belongs("remote-side-1.", &here));
    assert!(!belongs("remote-side-1.x", &here));
    assert!(!belongs("remote-3", &here));
    assert!(!belongs("side-1", &here));
}

/// prune removes an unused worktree unless a running job claims it or a job
/// is claiming it now, and never removes a worktree of a checkout here. When
/// the job id in a claim names no pid, prune keeps the worktree and says
/// why.
#[test]
fn an_unused_worktree_goes_unless_a_running_job_claims_it() {
    let here = names(&["bae", "side-1"]);
    let runs = |id: &str| match id {
        "live-1" => Some(Holder::Runs),
        "dead-1" => Some(Holder::Gone),
        _ => None,
    };
    assert_eq!(
        judge(&worktree("remote-3", Claim::Free), &here, IDLE, runs),
        Judged::Unused("no checkout of bae here is named 3".to_string())
    );
    assert_eq!(
        judge(&worktree("remote-3", Claim::Job("dead-1".into())), &here, IDLE, runs),
        Judged::Unused("no checkout of bae here is named 3, and the process of job dead-1, which claimed it, is gone".to_string())
    );
    assert_eq!(
        judge(
            &worktree("remote-3", Claim::Job("live-1".into())),
            &here,
            IDLE,
            runs
        ),
        Judged::Used
    );
    assert_eq!(
        judge(&worktree("remote-3", Claim::Job("junk".into())), &here, IDLE, runs),
        Judged::Kept("no checkout of bae here is named 3, but the job id \"junk\" in its claim names no pid builds can check".to_string())
    );
    assert_eq!(
        judge(&worktree("remote-3", Claim::Starting), &here, IDLE, runs),
        Judged::Used
    );
    assert_eq!(
        judge(&worktree("remote-side-1.2", Claim::Free), &here, IDLE, runs),
        Judged::Used
    );
}

/// A worktree of a checkout here goes once no job has used it for the idle
/// days, as a free side worktree goes, unless a running job claims it; a
/// worktree whose last job's end the host cannot read stays, and prune says why.
#[test]
fn an_idle_worktree_of_a_checkout_here_goes() {
    let here = names(&["side-1"]);
    let runs = |id: &str| match id {
        "live-1" => Some(Holder::Runs),
        "dead-1" => Some(Holder::Gone),
        _ => None,
    };
    let idle = |claim: Claim| HostWorktree {
        ended: Some(NOW - 4 * 86400),
        ..worktree("remote-side-1", claim)
    };
    assert_eq!(
        judge(&idle(Claim::Free), &here, IDLE, runs),
        Judged::Unused("no job has used it for 4 days".to_string())
    );
    assert_eq!(
        judge(&idle(Claim::Job("dead-1".into())), &here, IDLE, runs),
        Judged::Unused(
            "no job has used it for 4 days, and the process of job dead-1, which claimed it, is gone"
                .to_string()
        )
    );
    assert_eq!(
        judge(&idle(Claim::Job("live-1".into())), &here, IDLE, runs),
        Judged::Used
    );
    assert_eq!(
        judge(&worktree("remote-side-1", Claim::Free), &here, IDLE, runs),
        Judged::Used
    );
    let unknown = HostWorktree {
        ended: None,
        ..worktree("remote-side-1", Claim::Free)
    };
    assert_eq!(
        judge(&unknown, &here, IDLE, runs),
        Judged::Kept(
            "the host could not read its modified time, which says when its last job ended"
                .to_string()
        )
    );
}

/// Adds worktree <name> of the host's clone <clone>, with a build root in the
/// host's builds root, and claims it with <claim> when one is given.
fn host_worktree(home: &Path, clone: &Path, name: &str, claim: Option<&str>) {
    let wt = home.join("dev/demo-worktrees").join(name);
    git(
        clone,
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            &wt.display().to_string(),
        ],
    );
    let root = home.join(crate::host::REMOTE_ROOT).join("demo").join(name);
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("built"), "x").unwrap();
    if let Some(id) = claim {
        let job = home.join(format!("dev/demo-worktrees/{name}.job"));
        std::fs::create_dir_all(&job).unwrap();
        std::fs::write(job.join("id"), format!("{id}\n")).unwrap();
    }
}

/// The build roots of the host's worktrees of demo, in its <home>.
fn roots_of(home: &Path) -> std::path::PathBuf {
    home.join(crate::host::REMOTE_ROOT).join("demo")
}

/// prune removes each worktree on a host that belongs to no checkout here,
/// with its build root, including one whose claim's job is gone, and keeps
/// the worktrees of the checkouts here, the one a running job claims, and
/// everything with --dry-run. prune skips a host that does
/// not answer.
#[test]
fn prune_removes_the_worktrees_on_a_host_that_no_checkout_uses() {
    let scratch = Scratch::new("remote-worktrees");
    let places = scratch.places();
    let clone_here = places.home.join("dev/demo");
    crate::testing::repo(&clone_here, "target 1G\n");
    git(
        &clone_here,
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            &places
                .home
                .join("dev/demo-worktrees/side-1")
                .display()
                .to_string(),
        ],
    );
    let home = scratch.dir.join("remote-home");
    std::fs::create_dir_all(home.join("dev")).unwrap();
    let clone = home.join("dev/demo");
    git(
        &scratch.dir,
        &[
            "clone",
            "-q",
            &clone_here.display().to_string(),
            &clone.display().to_string(),
        ],
    );
    let ssh = fake_ssh(&scratch, &home);
    let hosts = crate::host::hosts_file(&places);
    std::fs::create_dir_all(hosts.parent().unwrap()).unwrap();
    std::fs::write(&hosts, "m1 u@m1 10\ngone unreachable 4\n").unwrap();
    let live = crate::remote::job_id();
    let dead = format!("{}-{}", gone_pid(), live.split_once('-').unwrap().1);
    host_worktree(&home, &clone, "remote-demo", None);
    host_worktree(&home, &clone, "remote-side-1", None);
    host_worktree(&home, &clone, "remote-side-1.2", None);
    host_worktree(&home, &clone, "remote-3", None);
    host_worktree(&home, &clone, "remote-4", Some(&dead));
    host_worktree(&home, &clone, "remote-5", Some(&live));
    let all = [
        "remote-demo",
        "remote-side-1",
        "remote-side-1.2",
        "remote-3",
        "remote-4",
        "remote-5",
    ];
    let present = || -> Vec<&str> {
        all.iter()
            .copied()
            .filter(|name| home.join("dev/demo-worktrees").join(name).exists())
            .collect()
    };

    // No job has used remote-side-1.2 for 4 days.
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(4 * 86400);
    std::fs::File::open(home.join("dev/demo-worktrees/remote-side-1.2"))
        .unwrap()
        .set_modified(old)
        .unwrap();
    let idle = Idle {
        now: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64,
        days: 3,
    };

    prune(&places, &ssh, Run::Dry, idle).unwrap();
    assert_eq!(present(), all, "a dry run removes nothing");

    prune(&places, &ssh, Run::Real, idle).unwrap();
    assert_eq!(present(), ["remote-demo", "remote-side-1", "remote-5"]);
    assert!(!roots_of(&home).join("remote-side-1.2").exists());
    let roots = roots_of(&home);
    assert!(!roots.join("remote-3").exists());
    assert!(!roots.join("remote-4").exists());
    assert!(roots.join("remote-5/built").exists());
    assert!(!home.join("dev/demo-worktrees/remote-3.job").exists());
    assert!(!home.join("dev/demo-worktrees/remote-4.job").exists());
    assert!(home.join("dev/demo-worktrees/remote-5.job/id").exists());
    let listed = String::from_utf8(
        std::process::Command::new("git")
            .arg("-C")
            .arg(&clone)
            .args(["worktree", "list", "--porcelain"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    assert!(!listed.contains("remote-3"), "{listed}");
}

/// A worktree another job claimed since the listing stays.
#[test]
fn a_worktree_a_job_claimed_since_the_listing_stays() {
    let scratch = Scratch::new("remote-worktrees-claimed");
    let places = scratch.places();
    let home = scratch.dir.join("remote-home");
    let clone = home.join("dev/demo");
    crate::testing::repo(&clone, "target 1G\n");
    let ssh = fake_ssh(&scratch, &home);
    host_worktree(&home, &clone, "remote-3", Some("41-17"));
    let host = Host {
        band: None,
        name: "m1".to_string(),
        target: Some("u@m1".to_string()),
        cores: 10,
        speed: Some(1.0),
    };
    // The listing saw job 40's claim; job 41 holds it now.
    let seen = worktree("remote-3", Claim::Job("40-17".to_string()));
    let seen = HostWorktree {
        repo: "demo".to_string(),
        ..seen
    };
    let transport = Transport {
        places: &places,
        ssh: &ssh,
        host: &host,
    };
    let said = transport
        .ask(&remove_script(&host, &seen), "removing a job worktree")
        .unwrap()
        .unwrap_err();
    assert!(said.contains("a job claimed"), "{said}");
    assert!(home.join("dev/demo-worktrees/remote-3/.git").exists());
    assert_eq!(
        std::fs::read_to_string(home.join("dev/demo-worktrees/remote-3.job/id")).unwrap(),
        "41-17\n"
    );
}
