use super::*;
use crate::token_pool::JobNow;

fn job(what: &str, started_ms: i64, tokens: u32, waiting: bool, waited_ms: u64) -> JobNow {
    JobNow {
        what: what.to_string(),
        started_ms,
        tokens,
        waiting,
        waited_ms,
        placing: false,
    }
}

fn pool(host: &str, total: u32, jobs: Vec<JobNow>) -> HostPool {
    HostPool {
        host: host.to_string(),
        pool: Ok(PoolNow { total, jobs }),
    }
}

fn maps() -> (HashMap<String, String>, HashMap<String, String>) {
    (
        HashMap::from([("/w/side-11".to_string(), "agent-instructions".to_string())]),
        HashMap::from([
            ("bae".to_string(), "bae".to_string()),
            ("agent-instructions".to_string(), "builds".to_string()),
        ]),
    )
}

/// A job's words give its agent and its name with no path, and the repo of
/// its worktree or of its app build gives its project.
#[test]
fn a_job_is_named_by_its_agent_and_command_and_grouped_by_project() {
    let (paths, projects) = maps();
    let page = page(
        &[pool(
            "local",
            14,
            vec![
                job("bae's mac-1, step bridge", 1_000, 5, false, 4_000),
                job("builds cargo check in /w/side-11", 2_000, 6, false, 0),
                job(
                    "builds cargo check in /elsewhere/side-3",
                    3_000,
                    3,
                    false,
                    0,
                ),
            ],
        )],
        &[],
        &paths,
        &Projects {
            of_path: &HashMap::new(),
            of_repo: &projects,
        },
    );
    let seen: Vec<String> = page
        .projects
        .iter()
        .flat_map(|p| {
            p.jobs
                .iter()
                .map(move |j| format!("{}: {} / {} / {}", p.project, j.agent, j.job, j.tokens))
        })
        .collect();
    assert_eq!(
        seen,
        vec![
            "bae: mac-1 / bridge step / 5".to_string(),
            "builds: side-11 / builds cargo check / 6".to_string(),
            format!("{OTHER}: side-3 / builds cargo check / 3"),
        ]
    );
    assert_eq!(
        (page.pools[0].held, page.pools[0].total),
        (14, 14),
        "tokens held, of the total"
    );
}

/// Within a project the jobs of every host come oldest first, and a job that
/// still waits in the ledger comes by when it began to wait, with no token.
#[test]
fn a_projects_jobs_come_oldest_first_across_hosts_with_the_ledgers_waiting_jobs() {
    let (paths, projects) = maps();
    let waiter = crate::reservations::Waiter {
        pid: 1,
        joined: 1_500 * 1_000_000,
        number: 0,
        priority: crate::reservations::Priority::Normal,
        job: crate::reservations::Job::Run,
        what: "bae's mac-2, step tests".to_string(),
        worktree: None,
        things: Default::default(),
        hosts: vec!["local".to_string(), "m1".to_string()],
        looks: Vec::new(),
    };
    let page = page(
        &[
            pool(
                "local",
                14,
                vec![job("bae's mac-1, step a", 2_000, 1, false, 0)],
            ),
            pool(
                "m1",
                10,
                vec![job("bae's mac-3, step b", 1_000, 2, false, 0)],
            ),
        ],
        &[waiter],
        &paths,
        &Projects {
            of_path: &HashMap::new(),
            of_repo: &projects,
        },
    );
    let rows: Vec<(&str, &str, u32, bool)> = page.projects[0]
        .jobs
        .iter()
        .map(|j| (j.host.as_str(), j.agent.as_str(), j.tokens, j.waiting))
        .collect();
    assert_eq!(
        rows,
        vec![
            ("m1", "mac-3", 2, false),
            ("local or m1", "mac-2", 0, true),
            ("local", "mac-1", 1, false),
        ]
    );
}

/// A host whose pool cannot be read is an error line, and counts no tokens.
#[test]
fn a_host_whose_pool_cannot_be_read_is_an_error_not_a_pool() {
    let (paths, projects) = maps();
    let page = page(
        &[HostPool {
            host: "m1".to_string(),
            pool: Err("no token pool".to_string()),
        }],
        &[],
        &paths,
        &Projects {
            of_path: &HashMap::new(),
            of_repo: &projects,
        },
    );
    assert_eq!(page.errors, vec!["m1: no token pool".to_string()]);
    assert!(page.pools.is_empty() && page.projects.is_empty());
}

/// A project's jobs sit under one heading, whichever host they run on and
/// however they interleave with another project's, and the projects come by
/// name with "other" last, so no heading moves as jobs end.
#[test]
fn a_project_has_one_heading_and_the_projects_keep_a_stable_order() {
    let (paths, projects) = maps();
    let page = page(
        &[
            pool(
                "local",
                14,
                vec![
                    job("builds cargo check in /w/side-11", 1_000, 1, false, 0),
                    job("bae's mac-1, step a", 2_000, 1, false, 0),
                    job("run something", 2_500, 1, false, 0),
                ],
            ),
            pool(
                "m1",
                10,
                vec![
                    job("bae's mac-2, step b", 3_000, 1, false, 0),
                    job("builds cargo check in /w/side-11", 4_000, 1, false, 0),
                ],
            ),
        ],
        &[],
        &paths,
        &Projects {
            of_path: &HashMap::new(),
            of_repo: &projects,
        },
    );
    let names: Vec<&str> = page.projects.iter().map(|p| p.project.as_str()).collect();
    assert_eq!(names, vec!["bae", "builds", OTHER]);
    let bae: Vec<(&str, &str)> = page.projects[0]
        .jobs
        .iter()
        .map(|j| (j.host.as_str(), j.agent.as_str()))
        .collect();
    assert_eq!(bae, vec![("local", "mac-1"), ("m1", "mac-2")]);
    let builds: Vec<&str> = page.projects[1]
        .jobs
        .iter()
        .map(|j| j.host.as_str())
        .collect();
    assert_eq!(builds, vec!["local", "m1"]);
}

/// A job in a claimed worktree goes under the claim's project, and one in a
/// repo that two projects hold, with no claim, goes under neither.
#[test]
fn a_claimed_worktree_gives_its_jobs_project_and_a_shared_repo_gives_none() {
    let paths = HashMap::from([
        ("/w/side-10".to_string(), "agent-instructions".to_string()),
        ("/w/main".to_string(), "agent-instructions".to_string()),
    ]);
    let claimed = HashMap::from([("/w/side-10".to_string(), "builds".to_string())]);
    let page = page(
        &[pool(
            "local",
            14,
            vec![
                job("builds cargo clippy in /w/side-10", 1_000, 3, false, 0),
                job("builds cargo check in /w/main", 2_000, 1, false, 0),
            ],
        )],
        &[],
        &paths,
        &Projects {
            of_path: &claimed,
            of_repo: &HashMap::new(),
        },
    );
    let names: Vec<(&str, Vec<&str>)> = page
        .projects
        .iter()
        .map(|p| {
            (
                p.project.as_str(),
                p.jobs.iter().map(|j| j.agent.as_str()).collect(),
            )
        })
        .collect();
    assert_eq!(
        names,
        vec![("builds", vec!["side-10"]), (OTHER, vec!["main"])]
    );
}

/// A placement of <what>, which waits when <waiting>, else holds its token.
fn placing(what: &str, started_ms: i64, waiting: bool, waited_ms: u64) -> JobNow {
    JobNow {
        placing: true,
        ..job(what, started_ms, u32::from(!waiting), waiting, waited_ms)
    }
}

/// The rows of <page> as `host: agent / job / status`.
fn statuses(page: &JobsPage) -> Vec<String> {
    page.projects
        .iter()
        .flat_map(|p| p.jobs.iter())
        .map(|row| {
            let status = match (row.waiting, row.placing) {
                (true, _) => "waits",
                (false, true) => "starts",
                (false, false) => "runs",
            };
            format!("{}: {} / {} / {status}", row.host, row.agent, row.job)
        })
        .collect()
}

/// A job that waits for a core on two hosts shows as one row that names
/// both, and once one pool granted it a token, as that host's row.
#[test]
fn a_job_placed_on_two_hosts_shows_where_it_waits_then_where_it_starts() {
    let (paths, projects) = maps();
    let projects = Projects {
        of_path: &HashMap::new(),
        of_repo: &projects,
    };
    let waits = page(
        &[
            pool(
                "local",
                14,
                vec![placing("bae's side-1, step ios-bridge", 1_000, true, 2_000)],
            ),
            pool(
                "m1",
                10,
                vec![placing("bae's side-1, step ios-bridge", 1_000, true, 3_000)],
            ),
        ],
        &[],
        &paths,
        &projects,
    );
    assert_eq!(
        statuses(&waits),
        ["local or m1: side-1 / ios-bridge step / waits"]
    );
    assert_eq!(waits.projects[0].jobs[0].waited_ms, 3_000);
    let starts = page(
        &[
            pool(
                "local",
                14,
                vec![placing("bae's side-1, step ios-bridge", 1_000, true, 2_000)],
            ),
            pool(
                "m1",
                10,
                vec![placing(
                    "bae's side-1, step ios-bridge",
                    1_000,
                    false,
                    3_000,
                )],
            ),
        ],
        &[],
        &paths,
        &projects,
    );
    assert_eq!(statuses(&starts), ["m1: side-1 / ios-bridge step / starts"]);
}
