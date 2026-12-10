//! `builds cargo`: running the checkout's `prepare` programs on the Mac that
//! runs cargo, recording the build copies cargo used, so setup and prune keep
//! those while they delete the ones no build used for days, holding the
//! checkout's guard while the build runs, and pruning the copies it replaced
//! once it ends.
//!
//! When cargo exits, builds records the run in the project's database
//! (cargo_run.sql): when it started, cargo's subcommand, the host it ran on
//! with that host's load, how long cargo waited for its file locks
//! (lock_wait.rs), how long the run took, the hook check that started it,
//! when one did, and how it ended, from each line of its output
//! (cargo_run_outcome.rs). When builds cannot write the record, it says so on stderr,
//! and the run ends as cargo did. A host that runs cargo for a job records
//! nothing there: only this Mac holds the projects' stores. A run that a step
//! of an app build starts on a host hands its record to the build that runs
//! the step, which records it here (cargo_run_return.rs).

use std::collections::HashMap;
use std::io::BufReader;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

use crate::clock::Moment;

use rusqlite::{Connection, params};

use crate::cargo_place::{self, Choice};
use crate::checkout::Checkout;
use crate::fail;
use crate::fail::{Context, Fail, Result};
use crate::host::Load;
use crate::host::{LOCAL, Ssh};
use crate::places::{Places, Rules};
use crate::units::record::record;

/// The variable `builds checks run` sets for each check of a recorded hook
/// run (`hook_check_value`), so the `builds cargo` the check runs records
/// which check started it.
pub const HOOK_CHECK_VARIABLE: &str = "BUILDS_HOOK_CHECK";

/// The value of `HOOK_CHECK_VARIABLE` for the check at <position> of the hook
/// run that started at <started_at>: `<started_at>:<position>`.
pub fn hook_check_value(started_at: i64, position: u32) -> String {
    format!("{started_at}:{position}")
}

/// Reads a value `hook_check_value` made.
fn parse_hook_check(value: &str) -> Result<(i64, u32)> {
    let parsed = value
        .split_once(':')
        .and_then(|(at, position)| Some((at.parse().ok()?, position.parse().ok()?)));
    match parsed {
        Some(check) => Ok(check),
        None => fail!("{HOOK_CHECK_VARIABLE} is {value:?}, not <started_at>:<position>"),
    }
}

/// Where a hook check's `builds cargo` run ran, as the hook's stats show it
/// (hook_stats.rs `CheckRecord::place_text`): the host, that host's load when
/// builds picked it, and how long cargo waited for its file locks.
#[derive(Clone, Debug, PartialEq)]
pub struct HookCargo {
    pub host: String,
    pub load: Load,
    pub lock_wait: Option<Duration>,
}

/// Where the `builds cargo` runs that the checks of the hook run that started
/// at <started_at> in <worktree> started ran, keyed by each check's position.
/// When one check started several runs, the map keeps the longest.
pub fn hook_runs(
    conn: &Connection,
    worktree: &str,
    started_at: i64,
    path: &Path,
) -> Result<HashMap<u32, HookCargo>> {
    let what = || format!("reading {}", path.display());
    let mut statement = conn
        .prepare(
            "SELECT hook_position, host, cores, load, lock_wait_ms FROM builds_cargo_runs
             WHERE worktree = ?1 AND hook_started_at = ?2 ORDER BY ms",
        )
        .context(what)?;
    let rows = statement
        .query_map(params![worktree, started_at], |row| {
            let position = row.get::<_, i64>(0)? as u32;
            let run = HookCargo {
                host: row.get(1)?,
                load: Load {
                    cores: row.get::<_, i64>(2)? as u32,
                    one_minute: row.get(3)?,
                },
                lock_wait: row
                    .get::<_, Option<i64>>(4)?
                    .map(|ms| Duration::from_millis(ms as u64)),
            };
            Ok((position, run))
        })
        .context(what)?;
    let mut found = HashMap::new();
    // The query sorts the longest run last, so its insert replaces the
    // shorter ones.
    for row in rows {
        let (position, run) = row.context(what)?;
        found.insert(position, run);
    }
    Ok(found)
}

/// Each `builds cargo test` and `builds cargo nextest` run that started at or
/// after <since> and that no hook check started, as a wait (waits.rs), with
/// its host's load when builds picked the host.
pub fn test_waits(conn: &Connection, since: i64, path: &Path) -> Result<Vec<crate::waits::Wait>> {
    let what = || format!("reading {}", path.display());
    let mut statement = conn
        .prepare(
            "SELECT started_at, ms, cores, load FROM builds_cargo_runs
             WHERE started_at >= ?1 AND hook_started_at IS NULL
                 AND (subcommand = 'test' OR subcommand LIKE 'nextest %')",
        )
        .context(what)?;
    let rows = statement
        .query_map([since], |row| {
            Ok(crate::waits::Wait {
                kind: crate::waits::Kind::TestRun,
                started_at: row.get(0)?,
                ms: row.get::<_, i64>(1)? as u64,
                load: Some(Load {
                    cores: row.get::<_, i64>(2)? as u32,
                    one_minute: row.get(3)?,
                }),
            })
        })
        .context(what)?;
    rows.map(|row| row.context(what)).collect()
}

/// One `builds cargo` run, as builds records it once cargo exits.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct CargoRun {
    pub worktree: String,
    /// When `builds cargo` started, seconds since 1970.
    pub started_at: i64,
    /// cargo's subcommand (`test`, `nextest run`); None for a run that builds
    /// recorded before it kept the subcommand.
    pub subcommand: Option<String>,
    pub host: String,
    /// The host's cores and load when builds picked it.
    pub load: Load,
    /// None when cargo printed to a terminal, which builds does not read.
    pub lock_wait: Option<Duration>,
    pub took: Duration,
    /// The hook check that started it, when one did: its run's start and its
    /// position.
    pub hook_check: Option<(i64, u32)>,
    /// What cargo used on its host and the tokens its job held meanwhile,
    /// for a run that reserved its own place and that cargo's exit, not a
    /// signal, ended (cargo_run_cores.rs).
    pub usage: Option<crate::cargo_run_cores::Used>,
}

/// Writes <run>, which named <crates>, ended as <outcome> says and ran on
/// the tree and had the units that <read> gives (the tree None when git could
/// not read the worktree, the units None when builds read no verbose output),
/// to the database at <path>, and creates the database with its schema if it
/// does not exist.
pub fn record_run(
    path: &Path,
    run: &CargoRun,
    crates: &[String],
    outcome: &crate::cargo_run_outcome::Outcome,
    (tree, units): (
        Option<&crate::tree_state::TreeState>,
        Option<&crate::cargo_run_unit::Units>,
    ),
) -> Result<()> {
    let mut conn = crate::db::open(path, crate::db::Make::Allowed)?;
    let what = || format!("writing {}", path.display());
    let tx = conn.transaction().context(what)?;
    let ms = |took: Duration| took.as_millis() as i64;
    tx.execute(
        "INSERT INTO builds_cargo_runs (worktree, started_at, subcommand, host, cores, load, lock_wait_ms, ms, hook_started_at, hook_position)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![
            run.worktree,
            run.started_at,
            run.subcommand,
            run.host,
            run.load.cores,
            run.load.one_minute,
            run.lock_wait.map(ms),
            ms(run.took),
            run.hook_check.map(|(started_at, _)| started_at),
            run.hook_check.map(|(_, position)| position),
        ],
    )
    .context(what)?;
    let id = tx.last_insert_rowid();
    crate::cargo_run_crate::record(&tx, id, crates)?;
    crate::cargo_run_outcome::record(&tx, id, outcome)?;
    if let Some(usage) = &run.usage {
        crate::cargo_run_cores::record(&tx, id, usage)?;
    }
    if let Some(tree) = tree {
        crate::cargo_run_commit::record(&tx, id, Path::new(&run.worktree), tree)?;
    }
    if let Some(units) = units {
        crate::cargo_run_unit::record(&tx, id, units)?;
    }
    tx.commit().context(what)
}

/// Does <checkout> build with incremental compilation? Only main;
/// `role_config` says why.
pub fn builds_incrementally(checkout: &Checkout) -> bool {
    checkout.is_main()
}

/// The cargo settings a build in <checkout> takes from the checkout's role,
/// as `--config` arguments.
///
/// Every side worktree builds without incremental compilation. sccache
/// refuses every incremental compile, so with it off sccache keeps each
/// workspace crate a checkout built, and a build of the same sources in the
/// same checkout comes from the cache. sccache's key holds the folder cargo
/// compiles in and CARGO_MANIFEST_DIR, which for a workspace crate are the
/// checkout's, so no other checkout gets those entries. And the only
/// incremental folders are those a repo's lint wrapper keeps for the crates
/// it lints, which `prune` deletes after the idle hours (on 2026-11-10, before this,
/// deleting the incremental folders nothing had written for ten minutes in
/// five busy bae worktrees freed 38 GB).
/// Main, the person's checkout, keeps incremental, which halves an
/// edit-and-recheck loop's CPU in a checkout that stays on one branch.
///
/// A `--config` argument, not a `CARGO_*` variable: cargo hands its
/// environment on to rustc and sccache keys every `CARGO_*` variable, so
/// with a variable every dependency built through this command would get
/// other cache entries than the same dependency built by cargo run by hand
/// in the same checkout. The argument changes only what it sets.
fn role_config(checkout: Option<&Checkout>) -> &'static [&'static str] {
    match checkout {
        Some(checkout) if !builds_incrementally(checkout) => {
            &["--config", "build.incremental=false"]
        }
        _ => &[],
    }
}

/// `--locked`, which has cargo fail on a Cargo.lock that disagrees with the
/// manifests instead of rewriting it, unless cargo's own arguments in <args>
/// (those before any `--`) hold it already, or `--frozen`, which implies it.
/// Every build and every read (cargo_read.rs) runs locked, so none changes
/// the commit it runs on: a commit whose lock is stale fails at the cause,
/// and the checkout keeps the commit's lock.
pub fn locked_flag(args: &[String]) -> Option<&'static str> {
    let mut cargos = args.iter().take_while(|arg| *arg != "--");
    if cargos.any(|arg| arg == "--locked" || arg == "--frozen") {
        None
    } else {
        Some("--locked")
    }
}

/// Runs cargo with these arguments plus, unless they name a JSON message
/// format of their own (`MessageFormat`), the flag that has it report every
/// unit it uses on stdout, which the recorder reads, `--locked`
/// (`locked_flag`) and the settings of the checkout's role (`role_config`). Exits with cargo's status, or the
/// recorder's when cargo succeeded and a reported unit could not be recorded.
/// The arguments take the patches that a run which started this one gave
/// its checkout (cargo_patches.rs). An update builds nothing and runs as cargo_update.rs says, and a read as
/// cargo_read.rs says. A build adds its checkout's build root to <changed>.
pub fn cmd_cargo(builds: &crate::tool::Tool, args: &[String], person: bool) -> Result<()> {
    let (system, changed) = (&builds.system, &builds.changed);
    let dir = std::env::current_dir().context(|| "reading the working directory".to_string())?;
    let checkout = Checkout::at_keeping_env(&dir)?;
    let patched = with_inherited_patches(args, checkout.as_ref(), &|name: &str| {
        std::env::var_os(name)
    })?;
    let args = patched.as_deref().unwrap_or(args);
    let (subcommand, tool): (&[String], cargo_place::CargoTool) = match args
        .first()
        .map(String::as_str)
    {
        Some("update") => {
            ensure_toolchain_here(system, checkout.as_ref(), &dir)?;
            return crate::cargo_update::run(args);
        }
        Some(read) if crate::cargo_read::SUBCOMMANDS.contains(&read) => {
            ensure_toolchain_here(system, checkout.as_ref(), &dir)?;
            return crate::cargo_read::run(args);
        }
        Some(
            "build" | "check" | "clippy" | "doc" | "rustc" | "rustdoc" | "test" | "bench" | "run"
            | "install",
        ) => (&args[..1], cargo_place::CargoTool::Cargo),
        Some("nextest") => match args.get(1).map(String::as_str) {
            Some("run" | "list" | "archive") => (&args[..2], cargo_place::CargoTool::Nextest),
            other => fail!(
                "cargo: cargo nextest {} builds nothing; run it without builds",
                other.unwrap_or("")
            ),
        },
        Some("mutants") => (&args[..1], cargo_place::CargoTool::Mutants),
        None => fail!("{}", crate::command::Command::Cargo.usage_text()),
        Some(other) => fail!(
            "cargo: builds cargo runs builds, updates, mutants runs and the subcommands that only read the workspace, and cargo {other} is none of them; run it without builds"
        ),
    };
    let format = tool
        .message_flag()
        .map(|flag| MessageFormat::of(args, flag))
        .transpose()?;
    let began = Moment::now();
    let started_at = crate::app_timing::now();
    let places = Places::from_env()?;
    if let Some(checkout) = &checkout {
        changed.add(checkout.build_root(&places));
    }
    let key = checkout
        .as_ref()
        .map(|checkout| RunKey::of(checkout, subcommand));
    let env = |name: &str| std::env::var_os(name);
    let named = cargo_place::named_host(&env)?;
    let project = cargo_place::text_variable(&env, APP_BUILD_PROJECT_VARIABLE)?;
    let runner = crate::lake_run::Runner::from_env(&env)?;
    let ssh = system.ssh(&places.root);
    let what = format!(
        "builds cargo {} in {}",
        subcommand.join(" "),
        checkout
            .as_ref()
            .map_or(dir.clone(), |c| c.top.clone())
            .display()
    );
    let worktree = checkout.as_ref().map(|c| c.top.display().to_string());
    let standing = crate::reservations::Standing::of(
        crate::reservations::priority_of(&places, checkout.as_ref())?,
        person,
    );
    let say = |words: String| crate::output::note(words);
    let rule = crate::reservations::Rule::live(&places)?;
    let inherited = inherited_tokens(
        &places,
        &crate::procs::Processes::read()?,
        std::process::id() as i32,
        &env,
    )?;
    // The run's place in its host's token pool.
    let started_ms = crate::token_pool_job::now_ms();
    let watch = crate::cargo_run_outcome::Watch::default();
    // The choice, the reservation and, for a run that may leave this Mac,
    // what it leaves with (`Leaving`).
    let pick = || -> Result<(Choice, Reserved, Option<Leaving>)> {
        Ok(
            match (
                &inherited,
                cargo_place::may_leave(args, tool, checkout.as_ref(), &dir, &env)?,
            ) {
                (Some(fifo), _) => (
                    Choice::Here("the run is inside the job that started it".to_string()),
                    Reserved::Inherited(fifo.clone()),
                    None,
                ),
                (None, Err(why)) => {
                    cargo_place::note_runs_here(named.as_deref(), &why);
                    (
                        Choice::Here(why),
                        Reserved::Held(
                            Box::new(reserve_here(
                                (&places, rule),
                                standing,
                                (&what, worktree.as_deref()),
                                &say,
                            )?),
                            None,
                        ),
                        None,
                    )
                }
                (None, Ok(host_args)) => {
                    let checkout = checkout.as_ref().expect("a checkout was found");
                    let key = key.as_ref().expect("a checkout was found");
                    let warm;
                    let wanted = match named.as_deref() {
                        Some(name) => cargo_place::Wanted::Named(name),
                        // A mutants run copies the workspace and builds it afresh,
                        // so no host's last build is warm for it.
                        None if tool == cargo_place::CargoTool::Mutants => {
                            cargo_place::Wanted::Room
                        }
                        None => {
                            warm = warm_host(&places, checkout, key, project.as_deref());
                            match &warm {
                                Some(host) => cargo_place::Wanted::Warm(host),
                                None => cargo_place::Wanted::Room,
                            }
                        }
                    };
                    let macos = crate::cargo_needs::macos_package(args, checkout, &dir)?;
                    let chosen = cargo_place::choose(
                        &places,
                        &ssh,
                        Rules::from_env()?.passed_over_kib(),
                        &cargo_place::Placing {
                            repo: &checkout.repo(),
                            wanted,
                            runs: tool.runs(&key.subcommand),
                            macos: macos.as_deref(),
                            products: cargo_place::makes_products(host_args.words()),
                            standing,
                            what: &what,
                            worktree: worktree.as_deref(),
                            rule,
                            started_ms,
                        },
                        &say,
                    )?;
                    (
                        chosen.choice,
                        Reserved::Held(Box::new(chosen.reservation), None),
                        Some(Leaving {
                            args: host_args,
                            placed: chosen.placed,
                            others: chosen.others,
                        }),
                    )
                }
            },
        )
    };
    // A run of its own prepares its checkout first, so that it waits for the
    // toolchain's locks and a tool's build holding no place and no token.
    let prepared = match (&inherited, &checkout) {
        (None, Some(checkout)) => {
            prepare_before_reserving(&places, &ssh, checkout, &dir, &env)?;
            true
        }
        _ => false,
    };
    // A run of its own takes its build folder first, so that a run that
    // waits for another's compile holds no token meanwhile.
    let (choice, mut reservation, leaving) = match (&inherited, &checkout) {
        (None, Some(checkout)) if tool != cargo_place::CargoTool::Mutants => {
            crate::build_folder::before(&places, checkout, &say, &watch, || {
                let picked = pick()?;
                // A run that stays here starts any empty build folder of its
                // checkout from a warm sibling's, holding the folder's lock.
                if matches!(picked.0, Choice::Here(_)) {
                    crate::warm::fill(builds, checkout)?;
                }
                Ok(picked)
            })?
        }
        _ => pick()?,
    };
    let picked = match &choice {
        Choice::Here(_) => None,
        Choice::On(host, probe, _) => Some((host.name.clone(), probe.load())),
    };
    let cores = reservation.cores();
    // A mutants run's jobs stay within the cores reserved for it.
    let given = args;
    let capped_args;
    let args = match tool {
        cargo_place::CargoTool::Mutants => {
            capped_args = mutants_args(given, cores);
            &capped_args[..]
        }
        _ => args,
    };
    let (host_args, mut placed, others) = match leaving {
        Some(Leaving {
            args,
            placed,
            others,
        }) => (Some(args), placed, others),
        None => (None, None, Vec::new()),
    };
    // A run that stays here offers its crates' compiles to the other Macs
    // that could have taken it (remote_compile.rs).
    let offer = (picked.is_none() && !others.is_empty()).then(|| {
        (
            crate::rustc_wrapper::remote_compile::Offer {
                hosts: others.iter().map(|(name, _)| name.clone()).collect(),
                started_ms,
                what: what.clone(),
            },
            others.iter().map(|(_, cores)| cores).sum::<u32>(),
        )
    });
    let host_args = host_args.map(|host_args| match tool {
        cargo_place::CargoTool::Mutants => host_args.mutants_capped(cores),
        _ => host_args,
    });
    let makes_products = host_args
        .as_ref()
        .is_some_and(|host_args| cargo_place::makes_products(host_args.words()));
    let job = match (checkout.as_ref(), host_args) {
        (Some(checkout), Some(host_args)) => cargo_place::start(
            &places,
            &ssh,
            choice,
            checkout,
            "cargo",
            reservation.niced(cargo_place::host_command(
                &host_args,
                checkout,
                &dir,
                &env,
                (
                    &reservation.variables(),
                    started_ms,
                    &what,
                    placed.as_ref().map(|placed| placed.name.as_str()),
                ),
            )),
            &env,
        )?,
        _ => None,
    };
    // A host that refused the job leaves it to this Mac, where the run
    // reserves its place again, and its placement there ends, which frees
    // its token.
    if let (None, None, Some(_)) = (&inherited, &job, &picked) {
        drop(placed.take());
        let Reserved::Held(held, _) = &mut reservation else {
            unreachable!("a run of its own holds its reservation");
        };
        let here = reserve_here(
            (&places, rule),
            standing,
            (&what, worktree.as_deref()),
            &say,
        )?;
        drop(std::mem::replace(held, Box::new(here)));
    }
    // A run whose cargo runs here joins this Mac's token pool, and its
    // commands take their cores from its FIFO.
    if job.is_none()
        && let Reserved::Held(_, joined @ None) = &mut reservation
    {
        *joined = Some(crate::token_pool_job::Joined::join(
            &places.token_pool,
            started_ms,
            &what,
        )?);
        // The run's join ends its placement here.
        if picked.is_none()
            && let Some(placed) = placed
        {
            placed.joined(&crate::token_pool::socket(&places.token_pool))?;
        }
    }
    let cores = reservation.cores();
    let (host, load) = match (&job, picked) {
        (Some(_), Some(picked)) => picked,
        _ => (LOCAL.to_string(), Load::here()),
    };
    // What the worktree holds as cargo starts, read beside the run.
    let tree = checkout.as_ref().map(|checkout| {
        let top = checkout.top.clone();
        std::thread::spawn(move || crate::tree_state::read(&top))
    });
    let mut variables = reservation.variables();
    if let Some(checkout) = &checkout {
        variables.extend(crate::cargo_patches::variable(
            &checkout.top,
            &crate::cargo_patches::of_args(args),
        )?);
    }
    let exited = match (job, &format) {
        // Only cargo-mutants has no message format.
        (None, None) => prepared_here(
            prepared,
            &places,
            &ssh,
            checkout.as_ref(),
            &dir,
            &env,
            &variables,
        )
        .and_then(|()| run_before_here(checkout.as_ref(), &env, &variables))
        .and_then(|()| {
            let args = mutants_args(given, cores);
            let measure = usage_watch(&reservation, checkout.as_ref(), &env)?;
            run_mutants_here(
                &places,
                checkout.as_ref(),
                &args,
                &reservation,
                &env,
                measure,
            )
        })?,
        (None, Some(format)) => {
            // The reservation lasts until cargo has exited.
            prepared_here(
                prepared,
                &places,
                &ssh,
                checkout.as_ref(),
                &dir,
                &env,
                &variables,
            )
            .and_then(|()| run_before_here(checkout.as_ref(), &env, &variables))
            .and_then(|()| {
                let runner = runner.as_ref();
                build_runner_here(&places, checkout.as_ref(), runner, &env, &variables)
            })
            .and_then(|runner| {
                let setup = CargoSetup::read(&places, checkout.as_ref(), args, &env)?
                    .with_runner(runner)
                    .with_reservation(&reservation, &env, offer.as_ref());
                let measure = usage_watch(&reservation, checkout.as_ref(), &env)?;
                run_here(
                    &places,
                    checkout.as_ref(),
                    subcommand,
                    format,
                    args,
                    &setup,
                    (&watch, measure),
                )
            })?
        }
        (Some(job), _) => {
            // A build's products come back to this checkout.
            let back = checkout
                .as_ref()
                .filter(|_| makes_products)
                .map(|checkout| (checkout.top.clone(), checkout.build_root(&places)));
            cargo_place::finish(
                job,
                &watch,
                back.as_ref()
                    .map(|(top, root)| (top.as_path(), root.as_path())),
            )?
        }
    };
    // A host's `builds cargo` that a run here started tells that run what
    // cargo used there.
    if let (Reserved::Inherited(_), Some(used)) = (&reservation, &exited.used) {
        crate::output::answer_line_on_stderr(used.line());
    }
    // So does it tell what cargo's output said of the units it compiled.
    if let (Reserved::Inherited(_), Some(units)) = (&reservation, &exited.units)
        && cargo_place::text_variable(&env, crate::cargo_run_unit::ASK_VARIABLE)?.as_deref()
            == Some("1")
    {
        crate::output::answer_line_on_stderr(units.line());
    }
    // And, when that run asked, the products cargo made for the checkout's
    // packages, which it copies back (cargo_run_product.rs).
    if let (Reserved::Inherited(_), Some(checkout), 0) = (&reservation, &checkout, exited.code)
        && cargo_place::text_variable(&env, crate::cargo_run_product::ASK_VARIABLE)?.as_deref()
            == Some("1")
    {
        let products = crate::cargo_run_product::Products::of(
            &watch.made_in(&checkout.top)?,
            &checkout.top,
            &checkout.build_root(&places),
        )?;
        crate::output::answer_line_on_stderr(products.line());
    }
    let tree = tree.and_then(|read| match read.join().expect("the read does not panic") {
        Ok(tree) => Some(tree),
        Err(error) => {
            crate::output::note(format!(
                "builds could not read the commit this cargo run ran on: {error}"
            ));
            None
        }
    });
    if let (Some(checkout), Some(key)) = (&checkout, key) {
        let recorded = hook_check(&env).and_then(|hook_check| {
            let run = CargoRun {
                worktree: key.worktree,
                started_at,
                subcommand: Some(key.subcommand),
                host,
                load,
                lock_wait: exited.lock_wait,
                took: began.elapsed(),
                hook_check,
                usage: match (&reservation, exited.used) {
                    (Reserved::Held(..), Some(used))
                        if crate::run_end::RunEnd::of_code(exited.code)
                            != crate::run_end::RunEnd::Stopped =>
                    {
                        Some(used)
                    }
                    _ => None,
                },
            };
            let crates = crate::cargo_run_crate::named(args);
            let outcome = watch.outcome(exited.code);
            match cargo_place::text_variable(&env, crate::cargo_run_return::FILE_VARIABLE)? {
                // A step of an app build on a host: only this Mac holds the
                // store, so the row goes to the build that runs the step.
                Some(file) => crate::cargo_run_return::append(
                    Path::new(&file),
                    &crate::cargo_run_return::Returned {
                        run,
                        crates,
                        outcome,
                        units: exited.units,
                    },
                ),
                None => record_finished(
                    &places,
                    checkout,
                    project.as_deref(),
                    &run,
                    &crates,
                    &outcome,
                    (tree.as_ref(), exited.units.as_ref()),
                ),
            }
        });
        if let Err(error) = recorded {
            crate::output::note(format!(
                "builds could not record this cargo run: {}",
                error.text()
            ));
        }
    }
    let (tests, unread) = watch.tests();
    for line in crate::test_times::report(&tests) {
        crate::output::note(format!("test times: {line}"));
    }
    for why in unread {
        crate::output::note(format!("test times: {why}"));
    }
    match exited.code {
        0 => Ok(()),
        code => Err(Fail::Exit(code)),
    }
}

/// The hook check that started this run, from `HOOK_CHECK_VARIABLE` as
/// <env> reads it; None when no hook check started it.
fn hook_check(env: &dyn Fn(&str) -> Option<std::ffi::OsString>) -> Result<Option<(i64, u32)>> {
    cargo_place::text_variable(env, HOOK_CHECK_VARIABLE)?
        .map(|value| parse_hook_check(&value))
        .transpose()
}

/// The variable that names the project of the app build whose step runs
/// cargo (app_build.rs `run_lanes`). A job worktree's claim names no
/// project, and every word after `builds cargo` is cargo's, so in a repo two
/// projects hold this names the project, as `--project` does for other
/// commands: a worktree's claim outranks it.
pub const APP_BUILD_PROJECT_VARIABLE: &str = "BUILDS_APP_BUILD_PROJECT";

/// What `builds_cargo_runs` records a run under: the checkout's top folder
/// and cargo's subcommand (`clippy`, `nextest run`). `builds cargo` records
/// each run under its key and finds the checkout's last run of a subcommand
/// by it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunKey {
    pub worktree: String,
    pub subcommand: String,
}

impl RunKey {
    /// The key of a run in <checkout> of cargo's <subcommand> words.
    pub fn of(checkout: &Checkout, subcommand: &[String]) -> RunKey {
        RunKey {
            worktree: checkout.top.display().to_string(),
            subcommand: subcommand.join(" "),
        }
    }
}

/// What a run that may leave this Mac leaves with: the arguments a host
/// runs, and the placement whose token holds the core the run starts on,
/// when it was placed among several hosts (token_place.rs).
struct Leaving {
    args: cargo_place::HostArgs,
    placed: Option<crate::token_place::Placed>,
    /// The other Macs that could take the run (`cargo_place::Chosen`).
    others: Vec<(String, u32)>,
}

/// The host that ran the last recorded run of <key> in <checkout>, whose
/// build folder for the checkout holds that build, from the store of its
/// project: a tie goes to it (cargo_place.rs `choose`). None for a repo in
/// no project or a checkout with no such run. When the store cannot be
/// read, builds says so on stderr and places the run with no warm host.
fn warm_host(
    places: &Places,
    checkout: &Checkout,
    key: &RunKey,
    project: Option<&str>,
) -> Option<String> {
    let read = || -> Result<Option<String>> {
        let Some(path) = crate::lists::store::database_of(places, checkout, project)? else {
            return Ok(None);
        };
        let Some(conn) = crate::db::open_reader(&path)? else {
            return Ok(None);
        };
        last_host(&conn, key, &path)
    };
    read().unwrap_or_else(|error| {
        crate::output::note(format!(
            "builds could not read where this checkout's last cargo {} ran, so it places the run with no warm host: {}",
            key.subcommand,
            error.text()
        ));
        None
    })
}

/// The host of the newest run of <key> that the database at <path> records,
/// or None when it records none.
pub fn last_host(conn: &Connection, key: &RunKey, path: &Path) -> Result<Option<String>> {
    use rusqlite::OptionalExtension;
    conn.query_row(
        "SELECT host FROM builds_cargo_runs WHERE worktree = ?1 AND subcommand = ?2
         ORDER BY started_at DESC, id DESC LIMIT 1",
        params![key.worktree, key.subcommand],
        |row| row.get(0),
    )
    .optional()
    .context(|| format!("reading {}", path.display()))
}

/// Records <run>, which ended as <outcome> says and ran on <tree>, in the
/// database of <checkout>'s project; a repo in no project records nothing.
fn record_finished(
    places: &Places,
    checkout: &Checkout,
    project: Option<&str>,
    run: &CargoRun,
    crates: &[String],
    outcome: &crate::cargo_run_outcome::Outcome,
    read: (
        Option<&crate::tree_state::TreeState>,
        Option<&crate::cargo_run_unit::Units>,
    ),
) -> Result<()> {
    let Some(database) = crate::lists::store::database_of(places, checkout, project)? else {
        return Ok(());
    };
    record_run(&database, run, crates, outcome, read)
}

/// How cargo ended: its exit status (or the recorder's, `run_here`), and how
/// long it waited for its file locks, when builds read its messages.
pub struct Exited {
    pub code: i32,
    pub lock_wait: Option<Duration>,
    /// What cargo used on its host and the tokens its job held meanwhile,
    /// when a meter measured it.
    pub used: Option<crate::cargo_run_cores::Used>,
    /// What cargo's verbose output said of its units, when builds read it
    /// (cargo_run_unit.rs).
    pub units: Option<crate::cargo_run_unit::Units>,
}

/// What measures the cargo a run starts: the processes of the run's
/// reservation, and the FIFO of the job whose token time the pool says.
#[derive(Debug)]
struct Measure {
    watch: crate::step_meter::Watch,
    fifo: std::path::PathBuf,
}

impl Measure {
    /// Starts the meter; when it cannot start, builds says why and the run
    /// has no figures, and cargo runs all the same.
    fn start(self) -> Option<crate::cargo_run_cores::Metered> {
        match crate::cargo_run_cores::Metered::start(self.watch, &self.fifo) {
            Ok(metered) => Some(metered),
            Err(error) => {
                crate::output::note(format!(
                    "builds could not measure what cargo used: {}",
                    error.text()
                ));
                None
            }
        }
    }
}

/// What measures the cargo this process runs in <checkout> for the run
/// <reservation> holds: the processes of the run's reservation and its
/// job's FIFO. None for a run inside a step's or a job's reservation, whose
/// own meter counts its cargo, unless a run on this Mac started this one on
/// a host (`MEASURE_VARIABLE`), whose processes carry the reservation the run
/// here made. Fails when a host's run lacks that reservation, or a run here
/// joined no pool.
fn usage_watch(
    reservation: &Reserved,
    checkout: Option<&Checkout>,
    env: &dyn Fn(&str) -> Option<std::ffi::OsString>,
) -> Result<Option<Measure>> {
    let Some(checkout) = checkout else {
        return Ok(None);
    };
    let id = match reservation {
        Reserved::Held(held, _) => held.id(),
        Reserved::Inherited(_) => {
            if cargo_place::text_variable(env, crate::cargo_run_cores::MEASURE_VARIABLE)?.as_deref()
                != Some("1")
            {
                return Ok(None);
            }
            let Some(id) = cargo_place::text_variable(env, crate::reservations::ID_VARIABLE)?
            else {
                fail!(
                    "{} is set, and {} is not: the run that started this one on a host passes both",
                    crate::cargo_run_cores::MEASURE_VARIABLE,
                    crate::reservations::ID_VARIABLE
                );
            };
            id
        }
    };
    let Some(fifo) = reservation.fifo() else {
        fail!("the cargo run here joined no token pool, so builds cannot say what it held");
    };
    Ok(Some(Measure {
        watch: crate::step_meter::Watch {
            root: std::process::id() as i32,
            step: crate::step_meter::StepId::new(id, &checkout.top)?,
            simulator: None,
            gradle: false,
            since: crate::app_timing::now(),
        },
        fifo: fifo.to_path_buf(),
    }))
}

/// What cargo used, from <metered> once cargo has exited; builds says so
/// when it cannot tell, and the run has no figures.
fn finished(
    metered: Option<crate::cargo_run_cores::Metered>,
) -> Option<crate::cargo_run_cores::Used> {
    match metered?.finish() {
        Ok(used) => Some(used),
        Err(error) => {
            crate::output::note(format!(
                "builds could not measure what cargo used: {}",
                error.text()
            ));
            None
        }
    }
}

/// Does <env> belong to a run that a pre-commit hook check started
/// (`HOOK_CHECK_VARIABLE`)?
pub fn in_hook(env: &dyn Fn(&str) -> Option<std::ffi::OsString>) -> bool {
    env(HOOK_CHECK_VARIABLE).is_some_and(|value| !value.is_empty())
}

/// Installs, for a subcommand that runs on this Mac as given in <dir>, the
/// toolchain that <checkout>, the checkout <dir> is in, pins, when this Mac
/// lacks it.
fn ensure_toolchain_here(
    system: &crate::system::System,
    checkout: Option<&Checkout>,
    dir: &Path,
) -> Result<()> {
    match checkout {
        Some(checkout) => {
            crate::rust_toolchain::ensure_in(&Places::from_env()?, system, &checkout.top, dir)
        }
        None => Ok(()),
    }
}

/// On the Mac that runs cargo, before cargo in <dir>: installs the toolchain
/// the checkout pins when the Mac lacks it (rust_toolchain.rs), for every
/// run, a hook check's too. Then runs the checkout's `prepare` programs
/// (setup.rs) and puts each tool its manifest declares in place
/// for the checkout's key (`built_tools::ensure_all`): a commit that changes
/// a tool's sources changes its key, and the pre-commit hook builds no tool,
/// so the first cargo run after the change builds it. A host that runs cargo
/// for a job runs `builds cargo` itself, so its own run prepares its
/// worktree. A run a hook check started runs none: a hook installs and
/// fetches nothing, and its checks fail when what they need is missing. A
/// run inside a tool's own build (`BUILDS_TOOL_WORK` set) puts no tool in
/// place, since that build holds the lock the tool's key needs. Each program
/// it starts is one of the run whose variables are <run>
/// (`cargo_place::of_run`).
fn prepare_here(
    places: &Places,
    ssh: &Ssh,
    checkout: Option<&Checkout>,
    dir: &Path,
    env: &dyn Fn(&str) -> Option<std::ffi::OsString>,
    run: &[(&str, String)],
) -> Result<()> {
    let Some(checkout) = checkout else {
        return Ok(());
    };
    // The step that started this run prepared the checkout before it took
    // its things (`PREPARED_VARIABLE`), so this run waits for no prepare lock
    // while it holds them.
    if prepared_by_caller(checkout, env) {
        return Ok(());
    }
    prepare_with(
        places,
        ssh,
        checkout,
        dir,
        env,
        run,
        &crate::built_tools::Cores::Run(run),
    )
}

/// `prepare_here` for a run of its own, before it reserves its place, so
/// that its waits for the toolchain's locks and for a tool's build hold no
/// place and no core token. A tool's build takes its place as a `builds cargo
/// build` in <checkout> would (`built_tools::Cores::Own`). `builds app-build` runs
/// it for a checkout before the first step it admits (app_build.rs).
pub fn prepare_before_reserving(
    places: &Places,
    ssh: &Ssh,
    checkout: &Checkout,
    dir: &Path,
    env: &dyn Fn(&str) -> Option<std::ffi::OsString>,
) -> Result<()> {
    prepare_with(
        places,
        ssh,
        checkout,
        dir,
        env,
        &[],
        &crate::built_tools::Cores::Own { checkout, env },
    )
}

/// The variable by which a step of an app build tells the `builds cargo` runs
/// it starts that it prepared the checkout it names (`prepare_before_reserving`):
/// they install, prepare and build nothing there.
pub const PREPARED_VARIABLE: &str = "BUILDS_PREPARED_CHECKOUT";

/// Whether the caller of this run prepared <checkout> (`PREPARED_VARIABLE`).
fn prepared_by_caller(
    checkout: &Checkout,
    env: &dyn Fn(&str) -> Option<std::ffi::OsString>,
) -> bool {
    env(PREPARED_VARIABLE).is_some_and(|named| Path::new(&named) == checkout.top)
}

/// The steps of `prepare_here` with the tools' builds taking their cores from
/// <cores> and the prepare programs running with the variables <run>.
fn prepare_with(
    places: &Places,
    ssh: &Ssh,
    checkout: &Checkout,
    dir: &Path,
    env: &dyn Fn(&str) -> Option<std::ffi::OsString>,
    run: &[(&str, String)],
    cores: &crate::built_tools::Cores,
) -> Result<()> {
    crate::rust_toolchain::ensure_in(places, ssh.system(), &checkout.top, dir)?;
    if in_hook(env) {
        return Ok(());
    }
    crate::setup::prepare(places, &checkout.top, run)?;
    if env(crate::built_tools::WORK_VARIABLE).is_none() {
        crate::built_tools::ensure_all(places, ssh, &checkout.top, cores)?;
    }
    Ok(())
}

/// `prepare_here`, unless the run prepared its checkout (<prepared>) before it
/// reserved its place.
fn prepared_here(
    prepared: bool,
    places: &Places,
    ssh: &Ssh,
    checkout: Option<&Checkout>,
    dir: &Path,
    env: &dyn Fn(&str) -> Option<std::ffi::OsString>,
    run: &[(&str, String)],
) -> Result<()> {
    match prepared {
        true => Ok(()),
        false => prepare_here(places, ssh, checkout, dir, env, run),
    }
}

/// <args> with the patches that the run which started this one gave
/// <checkout>, the checkout of the working directory (cargo_patches.rs);
/// None when no run gave any, or it gave them for another checkout.
fn with_inherited_patches(
    args: &[String],
    checkout: Option<&Checkout>,
    env: &dyn Fn(&str) -> Option<std::ffi::OsString>,
) -> Result<Option<Vec<String>>> {
    let Some(value) = env(crate::cargo_patches::VARIABLE) else {
        return Ok(None);
    };
    let Some(value) = value.to_str() else {
        fail!(
            "{} is no UTF-8 text: {value:?}",
            crate::cargo_patches::VARIABLE
        );
    };
    let Some(checkout) = checkout else {
        return Ok(None);
    };
    let patches = crate::cargo_patches::inherited(value, &checkout.top);
    if patches.is_empty() {
        return Ok(None);
    }
    Ok(Some(crate::cargo_patches::with(args, &patches)))
}

/// Runs the program `BUILDS_CARGO_BEFORE` names, if any, in the checkout.
fn run_before_here(
    checkout: Option<&Checkout>,
    env: &dyn Fn(&str) -> Option<std::ffi::OsString>,
    run: &[(&str, String)],
) -> Result<()> {
    let Some(before) = cargo_place::Before::from_env(env) else {
        return Ok(());
    };
    match checkout {
        Some(checkout) => before.run_here(checkout, run),
        None => fail!(
            "{} names a program to run in the checkout, and the working directory is in none",
            cargo_place::BEFORE_VARIABLE
        ),
    }
}

/// Builds <runner>, the Lean executable `BUILDS_CARGO_LEAN` names, in
/// <checkout> on this Mac (`Runner::build_here`), and returns the variable to
/// set for cargo and its path; None when no runner is named.
fn build_runner_here(
    places: &Places,
    checkout: Option<&Checkout>,
    runner: Option<&crate::lake_run::Runner>,
    env: &dyn Fn(&str) -> Option<std::ffi::OsString>,
    run: &[(&str, String)],
) -> Result<Option<(String, std::path::PathBuf)>> {
    let Some(runner) = runner else {
        return Ok(None);
    };
    let Some(checkout) = checkout else {
        fail!(
            "{} names a Lean package of the checkout, and the working directory is in none",
            crate::lake_run::RUNNER_VARIABLE
        );
    };
    let path = runner.build_here(places, checkout, env, run)?;
    Ok(Some((runner.variable.clone(), path)))
}

/// The message format a run has cargo report in. builds reads cargo's JSON
/// messages to record the build copies cargo used (units/record.rs), and
/// passes them on to a caller that named a JSON form, as cargo prints them.
#[derive(Debug, PartialEq)]
enum MessageFormat {
    /// The caller named none: builds adds this argument, which has cargo
    /// print its diagnostics on stderr as it does with no format named, and
    /// keeps the messages.
    Builds(String),
    /// The caller named a JSON form, which cargo gets as the caller gave it.
    Callers,
}

impl MessageFormat {
    /// The format of a run with the arguments <args>, for a tool that takes
    /// its format in <flag> (`--message-format` for cargo,
    /// `--cargo-message-format` for nextest): the caller's when the
    /// arguments before any `--` name one. A form that is no JSON (`human`,
    /// `short`) fails, since cargo would then report no unit for builds to
    /// record, and cargo refuses two kinds of format.
    fn of(args: &[String], flag: &str) -> Result<MessageFormat> {
        let values = flag_values(args, flag);
        let named = !values.is_empty();
        let kinds: Vec<&str> = values
            .into_iter()
            .flatten()
            .flat_map(|value| value.split(','))
            .collect();
        if let Some(kind) = kinds
            .iter()
            .find(|kind| !kind.trim().to_ascii_lowercase().starts_with("json"))
        {
            fail!(
                "cargo: builds reads cargo's JSON messages to record the build copies cargo uses, so {flag} takes only a JSON form (json, json-diagnostic-short, json-diagnostic-rendered-ansi, json-render-diagnostics), and {kind} is none"
            );
        }
        Ok(if named {
            MessageFormat::Callers
        } else {
            MessageFormat::Builds(format!("{flag}=json-render-diagnostics"))
        })
    }

    /// The argument builds adds to cargo's.
    fn added(&self) -> Option<&str> {
        match self {
            MessageFormat::Builds(argument) => Some(argument),
            MessageFormat::Callers => None,
        }
    }
}

/// The value of each use of cargo's option <flag> in <args> before any
/// `--`, as `<flag> <value>` or `<flag>=<value>`, in their order: None for
/// a <flag> that ends the arguments with no value.
pub fn flag_values<'a>(args: &'a [String], flag: &str) -> Vec<Option<&'a str>> {
    let mut values = Vec::new();
    let mut given = args.iter().take_while(|arg| *arg != "--");
    while let Some(arg) = given.next() {
        if arg == flag {
            values.push(given.next().map(String::as_str));
        } else if let Some(value) = arg
            .strip_prefix(flag)
            .and_then(|rest| rest.strip_prefix('='))
        {
            values.push(Some(value));
        }
    }
    values
}

/// Runs cargo here, with the recorder reading its output and <watch> each
/// line of it that reaches the caller, and what each of cargo's messages
/// that reaches the caller says (`MessageFormat`). When this process's
/// stderr is no terminal, cargo's messages pass through builds, which times
/// cargo's waits for its file locks and gives each line to <watch>; to a
/// terminal, cargo prints them itself, with its colors and progress bar.
/// cargo compiles through builds-rustc unless the caller names a wrapper of
/// its own (`rustc_wrapper::cargo_env`). A workspace wrapper under a tool's
/// link reaches cargo as the path of the key's build the link points at
/// (`built_tools::cargo_workspace_wrapper`), so cargo keeps each key's lint
/// results apart.
fn run_here(
    places: &Places,
    checkout: Option<&Checkout>,
    subcommand: &[String],
    format: &MessageFormat,
    args: &[String],
    setup: &CargoSetup,
    (watch, measure): (&crate::cargo_run_outcome::Watch, Option<Measure>),
) -> Result<Exited> {
    // Held until cargo has exited and the recorder has read its last line.
    let guard = crate::units::hold_guard(places, checkout)?;
    let started = crate::clock::now_seconds();
    let metered = measure.and_then(Measure::start);
    // SAFETY: isatty(2) reads nothing but the descriptor's kind.
    let relayed = unsafe { libc::isatty(libc::STDERR_FILENO) } == 0;
    let verbosity =
        crate::cargo_run_unit::Verbosity::of(subcommand, &args[subcommand.len()..], relayed);
    if verbosity != crate::cargo_run_unit::Verbosity::Unread {
        watch.reading_units();
    }
    let mut child = cargo_place::for_cargo(&mut Command::new("cargo"))
        .args(subcommand)
        .args(format.added())
        .args(verbosity.added())
        .args(&setup.config)
        .args(crate::cargo_token_runner::config(
            subcommand,
            &crate::this_program()?,
        ))
        .args(locked_flag(args))
        .args(&setup.linker)
        .args(&args[subcommand.len()..])
        .envs(setup.env())
        .envs(setup.variables.iter().map(|(name, value)| (*name, value)))
        .stdout(Stdio::piped())
        .stderr(if relayed {
            Stdio::piped()
        } else {
            crate::output::inherit()
        })
        .spawn()
        .context(|| "running cargo".to_string())?;
    let relay = child.stderr.take().map(|stderr| {
        crate::lock_wait::relay(
            stderr,
            crate::cargo_run_outcome::Tee::new(crate::output::child_stderr(), watch.clone())
                .of_stderr(verbosity),
        )
    });
    let stdout = child.stdout.take().expect("piped above");
    // A caller that named a JSON format reads cargo's messages on stdout,
    // and <watch> reads what they say. builds' own format passes them on to
    // no one, and <watch> keeps the products they name
    // (cargo_run_product.rs).
    let mut passed;
    let mut watched;
    let messages: &mut dyn crate::units::record::Messages = match format {
        MessageFormat::Builds(_) => {
            watched = crate::cargo_run_outcome::WatchedArtifacts(watch.clone());
            &mut watched
        }
        MessageFormat::Callers => {
            passed = crate::cargo_run_outcome::PassedMessages::new(
                crate::output::child_stdout().lock(),
                watch.clone(),
            );
            &mut passed
        }
    };
    let recorded = record(
        BufReader::new(stdout),
        &mut crate::cargo_run_outcome::Tee::new(
            crate::output::child_stdout().lock(),
            watch.clone(),
        ),
        messages,
        Some(&crate::units::runs::kind_key(subcommand)),
    );
    let status = child.wait().context(|| "waiting for cargo".to_string())?;
    let lock_wait = relay.map(|relay| relay.join().expect("the relay does not panic"));
    drop(guard);
    forget_unused_copies(
        places,
        checkout,
        subcommand,
        started,
        matches!(recorded, Ok(0)),
    );
    // cargo and the recorder print their own failures.
    let recorded = match recorded {
        Ok(code) | Err(Fail::Exit(code)) => code,
        Err(error) => {
            crate::output::note(error.text());
            1
        }
    };
    let code = if status.success() {
        recorded
    } else {
        crate::fail::exit_code(status)
    };
    Ok(Exited {
        code,
        lock_wait,
        used: finished(metered),
        units: crate::cargo_run_unit::read_from(watch, None),
    })
}

/// Counts the run of cargo's <subcommand> that began at <started> in
/// <checkout> and deletes the build copies no kind of run used lately
/// (units/runs.rs). A failure is said on stderr and never
/// changes how the run ended. A run whose recording did not mark every unit
/// it used (<marked>) is counted but deletes nothing: a copy no kind marked
/// is one no run used.
fn forget_unused_copies(
    places: &Places,
    checkout: Option<&Checkout>,
    subcommand: &[String],
    started: i64,
    marked: bool,
) {
    let Some(checkout) = checkout else { return };
    // An install builds in a target folder of its own.
    if subcommand[0] == "install" {
        return;
    }
    let done = crate::units::runs::after_run(
        places,
        checkout,
        &crate::units::runs::kind_key(subcommand),
        started,
        marked,
    );
    match done {
        Ok(Some(said)) => crate::output::note(said),
        Ok(None) => {}
        Err(error) => crate::output::note(format!(
            "builds could not delete the build copies no recent run used: {}",
            error.text()
        )),
    }
}

/// The FIFO a run takes its core tokens from when the step or the host's job
/// that started it gave it one (token_pool_job.rs `inherited`): the run is
/// inside that job, and reserves nothing and joins nothing itself. Fails when
/// the run descends from a reservation (`reservations::held_by_ancestor`) and
/// has no FIFO, since a script between the job and the run dropped the
/// variable and the run would join the pool a second time. A run with
/// neither is no job's.
fn inherited_tokens(
    places: &Places,
    processes: &crate::procs::Processes,
    pid: i32,
    env: &dyn Fn(&str) -> Option<std::ffi::OsString>,
) -> Result<Option<std::path::PathBuf>> {
    let fifo = crate::token_pool_job::inherited(env)?;
    if fifo.is_some() {
        return Ok(fifo);
    }
    match crate::reservations::held_by_ancestor(places, processes, pid)? {
        None => Ok(None),
        Some(held) => fail!(
            "this run descends from reservation {} ({}), and {} is not set: a script between them removed the variable, so pass it on to this command",
            held.id,
            held.what,
            crate::token_pool_job::VARIABLE
        ),
    }
}

/// The place of a program that builds starts in <checkout> outside any
/// `builds cargo` run, such as the build of a repo's tool that `builds tool`
/// or `builds setup` puts in place, so that a `builds cargo` the program runs,
/// in any folder, runs inside it: the FIFO of the job that started this
/// process, with <env> as its environment, or else a reservation of its own
/// on this Mac under <what> and a FIFO joined to this Mac's token pool.
pub fn reserve_for_program(
    places: &Places,
    checkout: &Checkout,
    what: &str,
    env: &dyn Fn(&str) -> Option<std::ffi::OsString>,
) -> Result<Reserved> {
    let inherited = inherited_tokens(
        places,
        &crate::procs::Processes::read()?,
        std::process::id() as i32,
        env,
    )?;
    if let Some(fifo) = inherited {
        return Ok(Reserved::Inherited(fifo));
    }
    let rule = crate::reservations::Rule::live(places)?;
    let standing = crate::reservations::Standing::of(
        crate::reservations::priority_of(places, Some(checkout))?,
        false,
    );
    let held = reserve_here(
        (places, rule),
        standing,
        (what, Some(&checkout.top.display().to_string())),
        &|words| crate::output::note(words),
    )?;
    let joined = crate::token_pool_job::Joined::join(
        &places.token_pool,
        crate::token_pool_job::now_ms(),
        what,
    )?;
    Ok(Reserved::Held(Box::new(held), Some(joined)))
}

/// What a run holds: nothing of its own inside the job that started it, whose
/// FIFO it takes its tokens from, or a reservation of its own, with the FIFO
/// it joined to this host's token pool once its cargo runs here.
pub enum Reserved {
    Inherited(std::path::PathBuf),
    Held(
        Box<crate::reservations::Reservation>,
        Option<crate::token_pool_job::Joined>,
    ),
}

impl Reserved {
    /// The cores of the run's host, which its tools run with.
    fn cores(&self) -> u32 {
        match self {
            Reserved::Inherited(_) => crate::procs::cores() as u32,
            Reserved::Held(held, _) => held.cores(),
        }
    }

    /// The FIFO the run's commands take their core tokens from; None for a
    /// run whose cargo runs on another host, which joins that host's pool.
    fn fifo(&self) -> Option<&Path> {
        match self {
            Reserved::Inherited(fifo) => Some(fifo),
            Reserved::Held(_, joined) => joined.as_ref().map(crate::token_pool_job::Joined::fifo),
        }
    }

    /// The variables of a run: its host's cores in `BUILDS_CORES`, its FIFO
    /// (token_pool_job.rs `variables_of`), and for a run that holds its
    /// reservation the mark of its processes as the job's
    /// (`reservations::ID_VARIABLE`). A run inside a job has no mark of its
    /// own: its processes carry the mark of the job.
    pub fn variables(&self) -> Vec<(&'static str, String)> {
        let mut variables = self.cargo_variables();
        if let Some(fifo) = self.fifo() {
            variables.extend(crate::token_pool_job::jobserver_variables_of(fifo));
        }
        variables
    }

    /// The variables of a run that cargo gets: `variables` without the FIFO
    /// as make's jobserver. cargo makes a jobserver of its own, of the run's
    /// `-j`, and starts every crate whose inputs are ready; each crate's
    /// compiler wrapper takes its token from the pool (rustc_wrapper.rs).
    pub fn cargo_variables(&self) -> Vec<(&'static str, String)> {
        let mut variables = match self {
            Reserved::Inherited(_) => {
                vec![(crate::reservations::VARIABLE, self.cores().to_string())]
            }
            Reserved::Held(held, _) => held.variables().to_vec(),
        };
        if let Some(fifo) = self.fifo() {
            variables.push((crate::token_pool_job::VARIABLE, fifo.display().to_string()));
        }
        variables
    }

    /// <command> under the priority of the run's job (`Reservation::niced`);
    /// a run inside a job starts no command on a host.
    fn niced(&self, command: Vec<String>) -> Vec<String> {
        match self {
            Reserved::Inherited(_) => command,
            Reserved::Held(held, _) => held.niced(command),
        }
    }
}

/// Reserves the place of a cargo run on this Mac: it uses none of the host's
/// things, so it starts at once unless builds is paused.
pub fn reserve_here(
    (places, rule): (&Places, crate::reservations::Rule),
    standing: crate::reservations::Standing,
    (what, worktree): (&str, Option<&str>),
    say: &dyn Fn(String),
) -> Result<crate::reservations::Reservation> {
    crate::reservations::reserve_here_as(
        (places, rule),
        crate::reservations::Job::Cargo,
        standing,
        (what, worktree),
        say,
    )
}

/// What cargo gets from the checkout's role and from the caller's
/// environment on this Mac, whatever it runs: cargo's settings (`--config`
/// words), the linker's, the compiler wrappers, and the variables that name
/// the build scripts' C and C++ compilers.
struct CargoSetup {
    config: Vec<String>,
    linker: Vec<String>,
    wrapper: Option<std::path::PathBuf>,
    workspace_wrapper: Option<std::path::PathBuf>,
    /// The top of the checkout the run builds, which the compiler wrapper
    /// reads (`rustc_wrapper::roots`).
    checkout: Option<std::path::PathBuf>,
    /// `CC_<target>` and `CXX_<target>` for each target the run builds,
    /// naming the scripts that run the compilers through `builds-cc`
    /// (`cc_wrapper::cargo_env`).
    compilers: Vec<(String, std::path::PathBuf)>,
    /// The variable that names the Lean runner and its path
    /// (`build_runner_here`).
    runner: Option<(String, std::path::PathBuf)>,
    /// The variables cargo gets from the run's reservation: the test threads
    /// of its test programs, one for each core of its host unless the caller
    /// set them, the id that marks the run's processes, and its FIFO
    /// (`Reserved::variables`).
    variables: Vec<(&'static str, String)>,
}

impl CargoSetup {
    /// What <checkout>'s role and <env> give a cargo run of <args>; builds'
    /// own rustc wrapper unless <env> names another
    /// (`rustc_wrapper::cargo_env`), the workspace wrapper as the key's build
    /// of the tool it links to (`built_tools::cargo_workspace_wrapper`), and
    /// the build scripts' compilers through `builds-cc` for each target the
    /// run builds (`cc_wrapper::cargo_env`).
    fn read(
        places: &Places,
        checkout: Option<&Checkout>,
        args: &[String],
        env: &dyn Fn(&str) -> Option<std::ffi::OsString>,
    ) -> Result<CargoSetup> {
        let workspace_wrapper = match (checkout, env("RUSTC_WORKSPACE_WRAPPER")) {
            (Some(checkout), Some(caller)) => {
                crate::built_tools::cargo_workspace_wrapper(&checkout.top, Path::new(&caller))?
            }
            _ => None,
        };
        Ok(CargoSetup {
            config: role_config(checkout)
                .iter()
                .map(|word| word.to_string())
                .collect(),
            linker: crate::linker::cargo_config(&places.home),
            wrapper: crate::rustc_wrapper::cargo_env(env("RUSTC_WRAPPER").as_deref(), &places.home),
            workspace_wrapper,
            checkout: checkout.map(|checkout| checkout.top.clone()),
            compilers: {
                let host = crate::host_platform::rust_target_here();
                let targets = crate::cc_wrapper::targets(args, &host);
                crate::cc_wrapper::cargo_env(&places.home, &targets, &host, env)?
            },
            runner: None,
            variables: Vec::new(),
        })
    }

    /// This setup with the run's test threads set to the cores of its host
    /// and its jobs to those cores, plus, with an <offer> of other hosts'
    /// <cores> to its compiles, theirs, which limits how many compiles cargo
    /// starts at once (the pools limit how many run, as each takes a token),
    /// and its processes marked as the reservation's job, with its FIFO in
    /// `BUILDS_TOKENS` and the offer in `remote_compile::HOSTS_VARIABLE`.
    fn with_reservation(
        mut self,
        reservation: &Reserved,
        env: &dyn Fn(&str) -> Option<std::ffi::OsString>,
        offer: Option<&(crate::rustc_wrapper::remote_compile::Offer, u32)>,
    ) -> CargoSetup {
        let cores = reservation.cores();
        let jobs = cores + offer.map_or(0, |(_, cores)| *cores);
        self.config.push("--config".to_string());
        self.config.push(format!("build.jobs={jobs}"));
        self.variables = ["RUST_TEST_THREADS", "NEXTEST_TEST_THREADS"]
            .into_iter()
            .filter(|name| env(name).is_none())
            .map(|name| (name, cores.to_string()))
            .chain(reservation.cargo_variables())
            .chain(offer.map(|(offer, _)| {
                (
                    crate::rustc_wrapper::remote_compile::HOSTS_VARIABLE,
                    offer.value(),
                )
            }))
            .collect();
        self
    }

    /// This setup with the Lean runner <runner>.
    fn with_runner(mut self, runner: Option<(String, std::path::PathBuf)>) -> CargoSetup {
        self.runner = runner;
        self
    }

    /// The environment variables cargo gets.
    fn env(&self) -> impl Iterator<Item = (&str, &std::path::PathBuf)> {
        let runner = self.runner.iter().map(|(name, path)| (name.as_str(), path));
        runner
            .chain(
                self.wrapper
                    .iter()
                    .map(|wrapper| ("RUSTC_WRAPPER", wrapper)),
            )
            .chain(
                self.workspace_wrapper
                    .iter()
                    .map(|wrapper| ("RUSTC_WORKSPACE_WRAPPER", wrapper)),
            )
            .chain(
                self.checkout
                    .iter()
                    .map(|top| (crate::rustc_wrapper::roots::VARIABLE, top)),
            )
            .chain(
                self.compilers
                    .iter()
                    .map(|(name, script)| (name.as_str(), script)),
            )
    }
}

/// <args> of a mutants run with its jobs capped to <cores>, saying so when it
/// lowers them.
fn mutants_args(args: &[String], cores: u32) -> Vec<String> {
    let (words, note) = crate::cargo_mutants::capped(args, cores);
    if let Some(note) = note {
        crate::output::note(note);
    }
    words
}

/// Runs `cargo mutants` here with the settings of the checkout's role as
/// `--cargo-arg` words (cargo_mutants.rs), holding the checkout's guard like
/// any build. cargo-mutants has no cargo message format for the recorder to
/// read, so its output passes through unread and no build copies are
/// recorded.
fn run_mutants_here(
    places: &Places,
    checkout: Option<&Checkout>,
    args: &[String],
    reservation: &Reserved,
    env: &dyn Fn(&str) -> Option<std::ffi::OsString>,
    measure: Option<Measure>,
) -> Result<Exited> {
    let setup = CargoSetup::read(places, checkout, args, env)?;
    let guard = crate::units::hold_guard(places, checkout)?;
    let metered = measure.and_then(Measure::start);
    let settings = crate::cargo_mutants::cargo_args(
        setup
            .config
            .iter()
            .map(String::as_str)
            .chain(locked_flag(args))
            .chain(setup.linker.iter().map(String::as_str)),
    );
    let status = cargo_place::for_cargo(&mut Command::new("cargo"))
        .arg("mutants")
        .args(settings)
        .args(&args[1..])
        .envs(setup.env())
        .envs(reservation.cargo_variables())
        .status()
        .context(|| "running cargo mutants".to_string())?;
    drop(guard);
    Ok(Exited {
        code: if status.success() {
            0
        } else {
            crate::fail::exit_code(status)
        },
        lock_wait: None,
        used: finished(metered),
        units: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Scratch, git, repo};

    /// builds adds its own format when the caller names none, takes the
    /// caller's JSON form in either spelling and ignores the arguments after
    /// `--`, and refuses a form that is no JSON.
    #[test]
    fn a_runs_message_format_is_the_callers_json_form_or_builds_own() {
        let of = |args: &[&str], flag: &str| {
            let args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
            MessageFormat::of(&args, flag)
        };
        assert_eq!(
            of(&["check", "-p", "x"], "--message-format").unwrap(),
            MessageFormat::Builds("--message-format=json-render-diagnostics".to_string())
        );
        assert_eq!(
            of(
                &["nextest", "run", "--message-format", "libtest-json"],
                "--cargo-message-format"
            )
            .unwrap(),
            MessageFormat::Builds("--cargo-message-format=json-render-diagnostics".to_string())
        );
        for args in [
            &["check", "--message-format=json"][..],
            &["check", "--message-format", "json-diagnostic-rendered-ansi"],
            &["check", "--message-format=json,json-diagnostic-short"],
            &[
                "test",
                "--message-format=json",
                "--",
                "--message-format=short",
            ],
        ] {
            assert_eq!(
                of(args, "--message-format").unwrap(),
                MessageFormat::Callers,
                "{args:?}"
            );
        }
        assert_eq!(
            of(
                &["nextest", "run", "--cargo-message-format=json"],
                "--cargo-message-format"
            )
            .unwrap(),
            MessageFormat::Callers
        );
        for args in [
            &["check", "--message-format=short"][..],
            &["check", "--message-format", "human"],
            &["check", "--message-format=json,short"],
        ] {
            assert!(of(args, "--message-format").is_err(), "{args:?}");
        }
    }

    /// A step-like parent holds a reservation, and the run below it has no
    /// `BUILDS_TOKENS`: the run fails naming the reservation and the
    /// variable, and reserves nothing of its own. With the variable it takes
    /// its tokens from the FIFO the variable names.
    #[test]
    fn a_run_below_a_reservation_that_lost_the_fifo_variable_fails_naming_both() {
        use crate::procs::{Process, Processes};
        let scratch = Scratch::new("cargo-run-ancestor");
        let places = scratch.places();
        let parent = std::process::id() as i32;
        let _held = crate::reservations::reserve_here_as(
            (&places, crate::testing::live_rule(&places)),
            crate::reservations::Job::Xcodebuild,
            crate::reservations::Standing::waits(crate::reservations::Priority::Normal),
            ("a step", None),
            &|_| {},
        )
        .unwrap();
        let process = |pid, ppid| Process {
            pid,
            ppid,
            uid: 0,
            name: "builds".to_string(),
            started: 0,
        };
        let listing = Processes::of(vec![process(4_000_000, parent), process(parent, 1)]);
        let id = crate::reservations::read(&places).unwrap().reserved[0]
            .id
            .clone();
        let without = |_: &str| None;
        let said = inherited_tokens(&places, &listing, 4_000_000, &without)
            .unwrap_err()
            .text();
        assert!(
            said.contains(&id) && said.contains(crate::token_pool_job::VARIABLE),
            "{said}"
        );
        let with =
            |name: &str| (name == crate::token_pool_job::VARIABLE).then(|| "/pool/jobs/7.0".into());
        assert_eq!(
            inherited_tokens(&places, &listing, 4_000_000, &with).unwrap(),
            Some(std::path::PathBuf::from("/pool/jobs/7.0"))
        );
        // A run below no reservation reserves its own.
        let stranger = Processes::of(vec![process(4_000_001, 1)]);
        assert_eq!(
            inherited_tokens(&places, &stranger, 4_000_001, &without).unwrap(),
            None
        );
        assert_eq!(
            crate::reservations::read(&places).unwrap().reserved.len(),
            1,
            "no run reserves a second place"
        );
    }

    /// Two runs in one build folder: the second says it waits and holds no
    /// core token while the first compiles, and reserves its place once the
    /// first's `Finished` line says it has.
    #[test]
    fn a_run_waiting_for_the_build_folder_reserves_nothing_until_the_run_before_it_has_compiled() {
        use crate::reservations::{Priority, Standing, read};
        let scratch = Scratch::new("cargo-folder");
        let places = scratch.places();
        let top = scratch.dir.join("demo");
        repo(&top, "target 1G\n");
        let checkout = Checkout::at(&top).unwrap().unwrap();
        let standing = Standing::waits(Priority::Normal);
        let run =
            |what: &str, watch: &crate::cargo_run_outcome::Watch, say: &(dyn Fn(String) + Sync)| {
                crate::build_folder::before(&places, &checkout, say, watch, || {
                    reserve_here(
                        (&places, crate::testing::live_rule(&places)),
                        standing,
                        (what, None),
                        say,
                    )
                })
                .unwrap()
            };
        let watch = crate::cargo_run_outcome::Watch::default();
        let _first = run("first", &watch, &|_| {});
        let (said, heard) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            let second = scope.spawn(|| {
                run("second", &Default::default(), &|words| {
                    said.send(words).unwrap()
                })
            });
            let words = heard.recv().unwrap();
            assert!(words.contains("holds no core token"), "{words}");
            assert_eq!(read(&places).unwrap().reserved.len(), 1);
            watch.line(b"    Compiling demo v0.1.0\n");
            watch.line(b"    Finished `dev` profile [unoptimized] target(s) in 1.2s\n");
            let _second = second.join().unwrap();
            assert_eq!(read(&places).unwrap().reserved.len(), 2);
        });
    }

    #[test]
    fn the_hook_check_comes_from_the_variable_the_env_reader_gives() {
        let named = |value: &'static str| {
            move |name: &str| (name == HOOK_CHECK_VARIABLE).then(|| value.into())
        };
        assert_eq!(
            hook_check(&named("1700000000:2")).unwrap(),
            Some((1_700_000_000, 2))
        );
        assert_eq!(hook_check(&|_: &str| None).unwrap(), None);
        assert!(hook_check(&named("soon")).is_err());
    }

    #[test]
    fn builds_records_a_run_no_hook_check_started_with_its_start_and_subcommand() {
        let scratch = Scratch::new("cargo-run-record");
        let path = scratch.dir.join(crate::db::DATABASE);
        let run = CargoRun {
            worktree: "/d/bae".into(),
            started_at: 100,
            subcommand: Some("nextest run".into()),
            host: "m1".into(),
            load: Load {
                cores: 10,
                one_minute: 4.0,
            },
            lock_wait: None,
            took: Duration::from_secs(30),
            hook_check: None,
            usage: None,
        };
        record_run(
            &path,
            &run,
            &["builds".to_string(), "boards".to_string()],
            &crate::cargo_run_outcome::Outcome::passed(),
            (None, None),
        )
        .unwrap();
        let conn = crate::db::open_reader(&path).unwrap().unwrap();
        let row: (i64, String, Option<i64>, i64) = conn
            .query_row(
                "SELECT started_at, subcommand, hook_started_at, ms FROM builds_cargo_runs",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .unwrap();
        assert_eq!(row, (100, "nextest run".to_string(), None, 30_000));
        let crates: Vec<String> = conn
            .prepare("SELECT crate FROM builds_cargo_run_crate ORDER BY crate")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .map(|row| row.unwrap())
            .collect();
        assert_eq!(crates, ["boards", "builds"]);
        assert!(hook_runs(&conn, "/d/bae", 100, &path).unwrap().is_empty());
    }

    /// A run's jobs and its test programs' threads are its host's cores,
    /// which reach the commands below it in `BUILDS_CORES` with its FIFO;
    /// test threads that the caller set stay as the caller set them.
    #[test]
    fn a_runs_jobs_and_test_threads_are_its_hosts_cores_and_its_fifo_reaches_cargo() {
        let setup = |caller: &[(&str, &str)]| {
            let caller: Vec<(String, std::ffi::OsString)> = caller
                .iter()
                .map(|(name, value)| (name.to_string(), (*value).into()))
                .collect();
            CargoSetup {
                config: Vec::new(),
                linker: Vec::new(),
                wrapper: None,
                workspace_wrapper: None,
                checkout: None,
                compilers: Vec::new(),
                runner: None,
                variables: Vec::new(),
            }
            .with_reservation(
                &Reserved::Inherited("/pool/jobs/7.0".into()),
                &|name| {
                    caller
                        .iter()
                        .find(|(set, _)| set == name)
                        .map(|(_, value)| value.clone())
                },
                None,
            )
        };
        let cores = crate::procs::cores().to_string();
        let fifo = crate::token_pool_job::variables_of(std::path::Path::new("/pool/jobs/7.0"));
        let plain = setup(&[]);
        assert_eq!(
            plain.config,
            ["--config".to_string(), format!("build.jobs={cores}")]
        );
        let expected: Vec<(&str, String)> = [
            ("RUST_TEST_THREADS", cores.clone()),
            ("NEXTEST_TEST_THREADS", cores.clone()),
            (crate::reservations::VARIABLE, cores.clone()),
        ]
        .into_iter()
        .chain(fifo[..1].to_vec())
        .collect();
        assert_eq!(plain.variables, expected);
        let set = setup(&[("RUST_TEST_THREADS", "1")]);
        assert_eq!(set.variables, expected[1..].to_vec());
    }

    /// A run that offers its compiles to other Macs starts as many as they
    /// and its host have cores, and names them to its compiles; its test
    /// threads stay its host's cores.
    #[test]
    fn a_run_that_offers_its_compiles_counts_the_other_macs_cores() {
        let offer = crate::rustc_wrapper::remote_compile::Offer {
            hosts: vec!["m1".to_string()],
            started_ms: 7,
            what: "a run".to_string(),
        };
        let setup = CargoSetup {
            config: Vec::new(),
            linker: Vec::new(),
            wrapper: None,
            workspace_wrapper: None,
            checkout: None,
            compilers: Vec::new(),
            runner: None,
            variables: Vec::new(),
        }
        .with_reservation(
            &Reserved::Inherited("/pool/jobs/7.0".into()),
            &|_| None,
            Some(&(offer.clone(), 10)),
        );
        let cores = crate::procs::cores();
        assert_eq!(
            setup.config,
            ["--config".to_string(), format!("build.jobs={}", cores + 10)]
        );
        assert!(
            setup
                .variables
                .contains(&("RUST_TEST_THREADS", cores.to_string()))
        );
        assert!(setup.variables.contains(&(
            crate::rustc_wrapper::remote_compile::HOSTS_VARIABLE,
            offer.value()
        )));
    }

    #[test]
    fn the_last_host_is_the_newest_run_of_the_same_subcommand_in_the_worktree() {
        let scratch = Scratch::new("cargo-run-last-host");
        let path = scratch.dir.join(crate::db::DATABASE);
        let run = |worktree: &str, started_at: i64, subcommand: &str, host: &str| CargoRun {
            worktree: worktree.into(),
            started_at,
            subcommand: Some(subcommand.into()),
            host: host.into(),
            load: Load {
                cores: 10,
                one_minute: 4.0,
            },
            lock_wait: None,
            took: Duration::from_secs(30),
            hook_check: None,
            usage: None,
        };
        record_run(
            &path,
            &run("/d/bae", 100, "clippy", "local"),
            &[],
            &crate::cargo_run_outcome::Outcome::passed(),
            (None, None),
        )
        .unwrap();
        record_run(
            &path,
            &run("/d/bae", 200, "clippy", "m1"),
            &[],
            &crate::cargo_run_outcome::Outcome::passed(),
            (None, None),
        )
        .unwrap();
        record_run(
            &path,
            &run("/d/bae", 300, "test", "local"),
            &[],
            &crate::cargo_run_outcome::Outcome::passed(),
            (None, None),
        )
        .unwrap();
        record_run(
            &path,
            &run("/d/other", 400, "clippy", "local"),
            &[],
            &crate::cargo_run_outcome::Outcome::passed(),
            (None, None),
        )
        .unwrap();
        let conn = crate::db::open_reader(&path).unwrap().unwrap();
        let last = |worktree: &str, subcommand: &str| {
            let key = RunKey {
                worktree: worktree.to_string(),
                subcommand: subcommand.to_string(),
            };
            last_host(&conn, &key, &path).unwrap()
        };
        assert_eq!(last("/d/bae", "clippy"), Some("m1".to_string()));
        assert_eq!(last("/d/bae", "test"), Some("local".to_string()));
        assert_eq!(last("/d/bae", "nextest run"), None);
        assert_eq!(last("/d/new", "clippy"), None);
    }

    fn role(dir: &Path) -> &'static [&'static str] {
        role_config(Checkout::at(dir).unwrap().as_ref())
    }

    #[test]
    fn every_build_runs_locked_and_names_the_flag_once() {
        let args = |words: &[&str]| {
            words
                .iter()
                .map(|word| word.to_string())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            locked_flag(&args(&["build", "-p", "app"])),
            Some("--locked")
        );
        assert_eq!(
            locked_flag(&args(&["install", "--locked", "--git", "x"])),
            None
        );
        assert_eq!(locked_flag(&args(&["test", "--frozen"])), None);
        assert_eq!(
            locked_flag(&args(&["run", "--", "--locked"])),
            Some("--locked"),
            "an argument after -- is the program's"
        );
    }

    #[test]
    fn a_run_here_first_runs_the_checkouts_prepare_programs() {
        use std::os::unix::fs::PermissionsExt;
        let scratch = Scratch::new("cargo-prepare");
        let places = scratch.places();
        let ssh = crate::testing::no_ssh();
        let top = scratch.dir.join("demo");
        repo(&top, "target 1G\nprepare prepare.sh\n");
        let program = top.join("prepare.sh");
        std::fs::write(&program, "#!/bin/sh\necho ran >> prepared.txt\n").unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        let checkout = Checkout::at(&top).unwrap();
        prepare_here(&places, &ssh, checkout.as_ref(), &top, &|_| None, &[]).unwrap();
        assert_eq!(
            std::fs::read_to_string(top.join("prepared.txt")).unwrap(),
            "ran\n"
        );
        prepare_here(&places, &ssh, None, &top, &|_| None, &[]).unwrap();

        // A run a hook check started runs none.
        let hook = |name: &str| (name == HOOK_CHECK_VARIABLE).then(|| "1700000000:2".into());
        prepare_here(&places, &ssh, checkout.as_ref(), &top, &hook, &[]).unwrap();
        assert_eq!(
            std::fs::read_to_string(top.join("prepared.txt")).unwrap(),
            "ran\n"
        );
    }

    /// A run inside a job measures nothing, and a run that a run on this
    /// Mac started on a host measures the reservation it carries, with the
    /// FIFO it inherited, or runs unmeasured when that FIFO's pool does not
    /// say what the job held.
    #[test]
    fn a_run_inside_a_job_measures_only_when_its_starter_asks() {
        let scratch = Scratch::new("cargo-usage-watch");
        let top = scratch.dir.join("demo");
        repo(&top, "target 1G\n");
        let checkout = Checkout::at(&top).unwrap().unwrap();
        let inherited = Reserved::Inherited("/pool/jobs/7.0".into());
        let none = |_: &str| None;
        assert!(
            usage_watch(&inherited, Some(&checkout), &none)
                .unwrap()
                .is_none()
        );
        let asked =
            |name: &str| (name == crate::cargo_run_cores::MEASURE_VARIABLE).then(|| "1".into());
        let said = usage_watch(&inherited, Some(&checkout), &asked)
            .unwrap_err()
            .text();
        assert!(said.contains(crate::reservations::ID_VARIABLE), "{said}");
        let both = |name: &str| match name {
            crate::cargo_run_cores::MEASURE_VARIABLE => Some("1".into()),
            crate::reservations::ID_VARIABLE => Some("7.0".into()),
            _ => None,
        };
        let measure = usage_watch(&inherited, Some(&checkout), &both)
            .unwrap()
            .unwrap();
        assert_eq!(measure.watch.step.reservation, "7.0");
        assert_eq!(measure.fifo, std::path::PathBuf::from("/pool/jobs/7.0"));
        // No pool says what the job held, so cargo runs unmeasured.
        assert!(measure.start().is_none());
        assert!(usage_watch(&inherited, None, &asked).unwrap().is_none());
    }

    #[test]
    fn a_run_inside_a_step_that_prepared_the_checkout_prepares_nothing() {
        use std::os::unix::fs::PermissionsExt;
        let scratch = Scratch::new("cargo-prepared-by-step");
        let places = scratch.places();
        let ssh = crate::testing::no_ssh();
        let top = scratch.dir.join("demo");
        repo(&top, "target 1G\nprepare prepare.sh\n");
        let program = top.join("prepare.sh");
        std::fs::write(&program, "#!/bin/sh\necho ran >> prepared.txt\n").unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        let checkout = Checkout::at(&top).unwrap().unwrap();
        let named = top.clone();
        let step = |name: &str| (name == PREPARED_VARIABLE).then(|| named.clone().into());
        prepare_here(&places, &ssh, Some(&checkout), &top, &step, &[]).unwrap();
        assert!(!top.join("prepared.txt").exists());
        // Another checkout's name prepares as usual.
        let other = |name: &str| (name == PREPARED_VARIABLE).then(|| "/elsewhere".into());
        prepare_here(&places, &ssh, Some(&checkout), &top, &other, &[]).unwrap();
        assert!(top.join("prepared.txt").exists());
        std::fs::remove_file(top.join("prepared.txt")).unwrap();
        // A run of its own prepares before it reserves its place.
        prepare_before_reserving(&places, &ssh, &checkout, &top, &|_| None).unwrap();
        assert_eq!(
            std::fs::read_to_string(top.join("prepared.txt")).unwrap(),
            "ran\n"
        );
    }

    #[test]
    fn a_run_here_installs_the_pinned_toolchain_even_for_a_hook_check() {
        let scratch = Scratch::new("cargo-toolchain");
        let places = scratch.places();
        let asked = scratch.dir.join("rustup-asked");
        scratch.stand_in(
            "rustup",
            &format!(
                "echo \"$*\" >> {}; echo 'no network' >&2; exit 1",
                crate::host::sh_quote(&asked.to_string_lossy())
            ),
        );
        let ssh = scratch.ssh();
        let top = scratch.dir.join("demo");
        repo(&top, "target 1G\n");
        std::fs::write(top.join("rust-toolchain"), "1.100.1\n").unwrap();
        let checkout = Checkout::at(&top).unwrap();
        let hook = |name: &str| (name == HOOK_CHECK_VARIABLE).then(|| "1700000000:2".into());
        let error = prepare_here(&places, &ssh, checkout.as_ref(), &top, &hook, &[])
            .unwrap_err()
            .text();
        assert!(error.contains("no network"), "{error}");
        let asked = std::fs::read_to_string(asked).unwrap();
        assert!(
            asked.contains("toolchain install 1.100.1 --no-self-update"),
            "{asked}"
        );
    }

    #[test]
    fn a_run_here_puts_the_checkouts_tools_in_place_unless_a_hook_or_a_tool_build_runs_it() {
        use std::os::unix::fs::PermissionsExt;
        let scratch = Scratch::new("cargo-tools");
        let places = scratch.places();
        let ssh = crate::testing::no_ssh();
        let top = scratch.dir.join("demo");
        repo(&top, "target 1G\ntool lints tool.sh built\n");
        let program = "#!/bin/sh\ncase \"$1\" in\nkey) echo chain-1 sources-1 ;;\nbuild) mkdir -p \"$2\"; echo tool > \"$2/tool\"; printf '#!/bin/sh\\n' > \"$2/check\"; chmod +x \"$2/check\" ;;\nesac\n";
        std::fs::write(top.join("tool.sh"), program).unwrap();
        std::fs::set_permissions(top.join("tool.sh"), std::fs::Permissions::from_mode(0o755))
            .unwrap();
        let checkout = Checkout::at(&top).unwrap();

        // A run a hook check started builds none, and neither does a run
        // inside a tool's own build.
        let hook = |name: &str| (name == HOOK_CHECK_VARIABLE).then(|| "1700000000:2".into());
        prepare_here(&places, &ssh, checkout.as_ref(), &top, &hook, &[]).unwrap();
        let building =
            |name: &str| (name == crate::built_tools::WORK_VARIABLE).then(|| "/work".into());
        prepare_here(&places, &ssh, checkout.as_ref(), &top, &building, &[]).unwrap();
        assert!(std::fs::symlink_metadata(top.join("built")).is_err());

        prepare_here(&places, &ssh, checkout.as_ref(), &top, &|_| None, &[]).unwrap();
        assert!(
            top.join("built/tool").is_file(),
            "the run built the key's tool"
        );
    }

    #[test]
    fn a_run_in_the_checkout_a_run_patched_builds_with_its_patches() {
        let scratch = Scratch::new("cargo-patches");
        let bae = scratch.dir.join("bae");
        repo(&bae, "target 1G\n");
        let coven = scratch.dir.join("coven");
        repo(&coven, "target 1G\n");
        let patch = "patch.\"https://github.com/bae-fm/coven\".coven.path=\"/c\"".to_string();
        let top = Checkout::at(&bae).unwrap().unwrap().top;
        let (name, value) = crate::cargo_patches::variable(&top, std::slice::from_ref(&patch))
            .unwrap()
            .unwrap();
        let given = |asked: &str| (asked == name).then(|| value.clone().into());
        let at = |dir: &Path| Checkout::at(dir).unwrap();
        let build = ["build".to_string(), "-p".to_string(), "x".to_string()];
        assert_eq!(
            with_inherited_patches(&build, at(&bae).as_ref(), &given).unwrap(),
            Some(vec![
                "build".to_string(),
                "-p".to_string(),
                "x".to_string(),
                "--config".to_string(),
                patch
            ])
        );
        assert_eq!(
            with_inherited_patches(&build, at(&coven).as_ref(), &given).unwrap(),
            None,
            "another checkout builds against another lock"
        );
        let outside = scratch.dir.join("fetched");
        std::fs::create_dir_all(&outside).unwrap();
        assert_eq!(
            with_inherited_patches(&build, at(&outside).as_ref(), &given).unwrap(),
            None
        );
        assert_eq!(
            with_inherited_patches(&build, at(&bae).as_ref(), &|_| None).unwrap(),
            None
        );
    }

    #[test]
    fn only_main_builds_incrementally() {
        let scratch = Scratch::new("cargo-role");
        let main = scratch.dir.join("demo");
        repo(&main, "target 1G\n");
        let side = scratch.dir.join("demo-worktrees/side-2");
        git(
            &main,
            &[
                "worktree",
                "add",
                "-q",
                "--detach",
                &side.display().to_string(),
            ],
        );
        std::fs::create_dir_all(side.join("crate/src")).unwrap();
        std::fs::create_dir_all(main.join("crate")).unwrap();
        let none: &[&str] = &[];
        let off: &[&str] = &["--config", "build.incremental=false"];
        assert_eq!(role(&side.join("crate/src")), off);
        assert_eq!(
            role(&scratch.dir.join("demo-worktrees/side-2")),
            off,
            "another side worktree"
        );
        assert_eq!(role(&main), none);
        assert_eq!(role(&main.join("crate")), none);
        assert_eq!(role(&scratch.dir), none, "outside any checkout");
    }
}
