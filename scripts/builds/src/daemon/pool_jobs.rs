//! The jobs table of the dashboard: every job joined to the token pool of a
//! host (token_pool.rs), this Mac's and each other host's, with the tokens
//! it holds now and how long it waited for one, grouped by project, and the
//! jobs of the core ledger (reservations.rs) that wait for a host before
//! they join a pool. A job that waits for a core on several hosts at once
//! (token_place.rs) has a placement in each of their pools, which the table
//! shows as one row that names every host it waits on, then, once a pool
//! granted it its token, as a row of that host that starts. The daemon asks each pool on its clock of the hosts
//! (`read`): this Mac's over the pool's socket, another host's through
//! `builds token-pool jobs` over ssh.

use std::collections::HashMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::host::{self, Ssh};
use crate::places::Places;
use crate::token_pool::PoolNow;

/// What one host's pool said, or why it said nothing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostPool {
    pub host: String,
    pub pool: Result<PoolNow, String>,
}

/// Asks the pool of every host, at the same time.
pub fn read(places: &Places, ssh: &Ssh) -> crate::fail::Result<Vec<HostPool>> {
    let hosts = host::all(places)?;
    let pools = crate::checkout::parallel_map(&hosts, |host| match &host.target {
        None => {
            let socket = crate::token_pool::socket(&places.token_pool);
            match crate::token_pool_serve::jobs(&socket) {
                Ok(Some(now)) => Ok(now),
                Ok(None) => Err(format!("no token pool listens on {}", socket.display())),
                Err(error) => Err(error.text()),
            }
        }
        Some(target) => host::script_output(
            ssh,
            target,
            "\"$HOME/.local/bin/builds\" token-pool jobs",
            &format!("asking the token pool of {}", host.name),
        )
        .and_then(|said| {
            serde_json::from_str(&said).map_err(|error| {
                format!(
                    "the token pool of {} said {:?}: {error}",
                    host.name,
                    said.trim()
                )
            })
        }),
    });
    Ok(hosts
        .into_iter()
        .zip(pools)
        .map(|(host, pool)| HostPool {
            host: host.name,
            pool,
        })
        .collect())
}

/// A host's tokens held, of its total.
#[derive(Serialize, Deserialize)]
pub struct PoolPage {
    pub host: String,
    pub held: u32,
    pub total: u32,
}

/// One row of the jobs table.
#[derive(Serialize, Deserialize)]
pub struct JobRow {
    pub host: String,
    /// The worktree or tree the job is for; empty when its words
    /// name none.
    pub agent: String,
    /// The command or step, with no path.
    pub job: String,
    /// The tokens its processes hold now.
    pub tokens: u32,
    pub waiting: bool,
    /// How long a waiting job has waited so far; for a running job, how long
    /// it waited before its first token.
    pub waited_ms: u64,
    /// Whether the job has not joined a pool yet: it waits for a core on the
    /// hosts the row names, or, granted one, starts on the one it names.
    pub placing: bool,
}

/// The rows of one project, in the pool's order: the oldest job first.
#[derive(Serialize, Deserialize)]
pub struct ProjectJobs {
    pub project: String,
    pub jobs: Vec<JobRow>,
}

/// What the page's jobs table draws.
#[derive(Default, Serialize, Deserialize)]
pub struct JobsPage {
    pub pools: Vec<PoolPage>,
    pub projects: Vec<ProjectJobs>,
    /// The hosts whose pool could not be read, each with why.
    pub errors: Vec<String>,
}

/// The project of jobs whose words name no repo.
pub const OTHER: &str = "other";

/// What a job's words say of who it is for: `builds cargo <args> in <path>`
/// names a worktree, and `<repo>'s <checkout>, step <step>` a step of an app
/// build, as earlier builds named them; the words of any other job are its
/// name.
struct Named {
    repo: Option<String>,
    path: Option<String>,
    agent: String,
    job: String,
}

fn named(what: &str) -> Named {
    if let Some((repo, rest)) = what.split_once("'s ")
        && let Some((checkout, step)) = rest.split_once(", step ")
    {
        return Named {
            repo: Some(repo.to_string()),
            path: None,
            agent: checkout.to_string(),
            job: format!("{step} step"),
        };
    }
    if let Some((command, path)) = what.rsplit_once(" in ")
        && command.starts_with("builds ")
        && path.starts_with('/')
    {
        return Named {
            repo: None,
            path: Some(path.to_string()),
            agent: Path::new(path)
                .file_name()
                .map_or(String::new(), |name| name.to_string_lossy().into_owned()),
            job: command.to_string(),
        };
    }
    Named {
        repo: None,
        path: None,
        agent: String::new(),
        job: what.to_string(),
    }
}

/// Where a job's project comes from: the project a worktree's claim names,
/// by the worktree's path, else the one project that holds its repo.
pub struct Projects<'a> {
    pub of_path: &'a HashMap<String, String>,
    pub of_repo: &'a HashMap<String, String>,
}

/// The page's jobs table from the pools <pools>, the jobs <waiting> in the
/// core ledger that no pool has yet, and where each name leads: <repo_of_path>
/// gives the repo of a worktree's path, and <projects> the project of a job.
pub fn page(
    pools: &[HostPool],
    waiting: &[crate::reservations::Waiter],
    repo_of_path: &HashMap<String, String>,
    projects: &Projects,
) -> JobsPage {
    let mut page = JobsPage::default();
    // (when it started, ms since 1970, its project, its row)
    let mut all: Vec<(i64, String, JobRow)> = Vec::new();
    let mut place = |started_ms: i64, what: &str, row: JobRow| {
        let who = named(what);
        let repo = who.repo.clone().or_else(|| {
            who.path
                .as_ref()
                .and_then(|path| repo_of_path.get(path))
                .cloned()
        });
        let project = who
            .path
            .as_ref()
            .and_then(|path| projects.of_path.get(path))
            .or_else(|| repo.and_then(|repo| projects.of_repo.get(&repo)))
            .cloned()
            .unwrap_or_else(|| OTHER.to_string());
        all.push((
            started_ms,
            project,
            JobRow {
                agent: who.agent,
                job: who.job,
                ..row
            },
        ));
    };
    // The placements of each pool: (the job's start, its words, its row).
    let mut placings: Vec<(i64, String, JobRow)> = Vec::new();
    for pool in pools {
        match &pool.pool {
            Err(error) => page.errors.push(format!("{}: {error}", pool.host)),
            Ok(now) => {
                page.pools.push(PoolPage {
                    host: pool.host.clone(),
                    held: now.jobs.iter().map(|job| job.tokens).sum(),
                    total: now.total,
                });
                for job in &now.jobs {
                    let row = JobRow {
                        host: pool.host.clone(),
                        agent: String::new(),
                        job: String::new(),
                        tokens: job.tokens,
                        waiting: job.waiting,
                        waited_ms: job.waited_ms,
                        placing: job.placing,
                    };
                    if job.placing {
                        placings.push((job.started_ms, job.what.clone(), row));
                    } else {
                        place(job.started_ms, &job.what, row);
                    }
                }
            }
        }
    }
    for (started_ms, what, row) in placements_of(placings) {
        place(started_ms, &what, row);
    }
    let now_ms = (crate::job_claim::now_nanos() / 1_000_000) as i64;
    for waiter in waiting {
        let joined_ms = (waiter.joined / 1_000_000) as i64;
        place(
            joined_ms,
            &waiter.what,
            JobRow {
                host: waiter.hosts.join(" or "),
                agent: String::new(),
                job: String::new(),
                tokens: 0,
                waiting: true,
                waited_ms: now_ms.saturating_sub(joined_ms).max(0) as u64,
                placing: false,
            },
        );
    }
    // Each project's jobs in the pool's order: oldest first. A stable sort
    // keeps one host's jobs in the order its pool gave. The projects come by
    // name, with `OTHER` last, so a project keeps its place as its jobs end.
    all.sort_by_key(|(started, _, _)| *started);
    for (_, project, row) in all {
        match page.projects.iter_mut().find(|p| p.project == project) {
            Some(found) => found.jobs.push(row),
            None => page.projects.push(ProjectJobs {
                project,
                jobs: vec![row],
            }),
        }
    }
    page.projects
        .sort_by(|a, b| (a.project == OTHER, &a.project).cmp(&(b.project == OTHER, &b.project)));
    page
}

/// One row for each job among the placements <placings> (each with its
/// job's start and words, by host): the row of the host whose pool granted
/// the job its token, which starts there, else one row that waits on every
/// host, named `a or b`, for as long as the longest wait.
fn placements_of(placings: Vec<(i64, String, JobRow)>) -> Vec<(i64, String, JobRow)> {
    let mut rows: Vec<(i64, String, JobRow)> = Vec::new();
    for (started_ms, what, row) in placings {
        match rows
            .iter_mut()
            .find(|(start, words, _)| *start == started_ms && *words == what)
        {
            None => rows.push((started_ms, what, row)),
            Some((_, _, kept)) if !kept.waiting => {}
            Some((_, _, kept)) if !row.waiting => *kept = row,
            Some((_, _, kept)) => {
                kept.host = format!("{} or {}", kept.host, row.host);
                kept.waited_ms = kept.waited_ms.max(row.waited_ms);
            }
        }
    }
    rows
}

#[cfg(test)]
#[path = "pool_jobs_tests.rs"]
mod tests;
