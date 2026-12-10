//! builds: owns this machine's build volume, /Volumes/Builds, and everything
//! on it. `builds help` says what it does; src/help.txt is that text.

// Everything builds prints goes through output.rs, which caps what a command
// says about its work; clippy.toml lists the functions that reach the streams
// without a print macro. Tests print what they like.
#![cfg_attr(
    not(test),
    deny(clippy::print_stdout, clippy::print_stderr, clippy::disallowed_methods)
)]
#![cfg_attr(test, allow(clippy::disallowed_methods))]

mod ack;
mod adhoc_run;
mod affected;
mod agent_command;
mod agent_end;
mod agent_launch;
mod agent_list;
mod agent_prompt;
mod agent_prune;
mod agent_record;
mod agent_stream;
mod app_build;
mod app_build_base_misses;
mod app_build_commit;
mod app_build_purpose;
mod app_build_rebase;
mod app_build_requested_commit;
mod app_build_reused_shots;
mod app_build_step_cpu;
mod app_build_step_failure;
mod app_build_step_shots;
mod app_build_step_swift;
mod app_build_step_tokens;
mod app_build_step_usage;
mod app_config;
mod app_design_shots;
mod app_job;
mod app_jobs;
mod app_landing;
mod app_place;
mod app_platform;
mod app_remote;
mod app_shots_drop;
mod app_site;
mod app_step_place;
mod app_timing;
mod app_tree;
mod args;
mod awake;
mod bazel;
mod bazel_outputs;
mod bazel_run;
mod branch_end;
mod brief;
mod build_app;
mod build_base;
mod build_folder;
#[cfg(test)]
#[path = "../build_source.rs"]
mod build_source;
#[cfg(test)]
#[path = "build_source_tests.rs"]
mod build_source_tests;
mod built_tools;
mod cache_entries;
mod capped_store;
mod card_profile;
mod card_state;
mod cargo;
mod cargo_mutants;
mod cargo_needs;
mod cargo_patches;
mod cargo_place;
mod cargo_program;
mod cargo_read;
mod cargo_run;
mod cargo_run_commit;
mod cargo_run_cores;
mod cargo_run_crate;
mod cargo_run_outcome;
mod cargo_run_product;
mod cargo_run_return;
mod cargo_run_unit;
mod cargo_token_runner;
mod cargo_update;
mod cc_wrapper;
mod changelog_check;
mod checkout;
mod checks;
mod checks_run;
mod child_input;
mod claim;
mod claimed_branch;
mod claude_sessions;
mod cleanup;
mod cleanup_service;
mod clock;
mod command;
mod comment_change;
mod comments;
mod commit_gate;
mod coordinator;
#[cfg(target_os = "macos")]
mod core_foundation;
mod daemon;
mod db;
mod derive;
mod design_artifacts;
mod design_canvas;
mod design_publish;
mod design_render;
mod design_run;
mod design_system_artifact;
mod design_system_assets;
mod discard;
mod download;
mod evict;
mod fail;
mod finder_dates;
mod fix;
mod fix_log;
mod fix_ran;
mod fix_timing;
mod fixes;
mod flock;
mod floor;
mod free_worktrees;
mod fsevents_log;
mod git;
mod glob;
mod gradle_daemons;
mod gradle_tokens;
mod group_run;
mod health;
mod held_connection;
mod help;
mod hook_check_failure;
mod hook_check_starts;
mod hook_impact;
mod hook_stats;
mod host;
mod host_alerts;
mod host_chrome;
mod host_dialog;
mod host_display;
mod host_guard;
mod host_hold;
mod host_installed;
mod host_linux;
mod host_lock;
mod host_memory;
mod host_platform;
mod host_sample;
mod host_scan;
mod host_setting_stack;
mod host_setup;
mod host_spare;
mod inbox;
mod install;
mod install_gate;
mod install_hook;
mod install_pending;
mod job_claim;
mod kept;
mod key_hash;
#[cfg(target_os = "macos")]
mod kqueue;
mod lake_run;
mod land;
mod land_run;
mod land_turns;
mod lane;
mod lean;
mod linker;
mod links;
mod listener;
mod lists;
mod lock_diff;
mod lock_wait;
mod lock_wake;
mod main_broken;
mod main_checkout;
mod manifest;
mod merged_command;
mod migrate;
mod model_tier;
mod nativelink_admin;
mod nativelink_queue;
mod nativelink_service;
mod nativelink_workers;
mod orphans;
mod output;
mod output_excerpt;
mod owned_tree;
mod pause;
mod percentile;
mod places;
mod proc_limit;
mod process;
mod process_readings;
mod procs;
mod programs;
mod project_flag;
mod prune;
mod python;
mod readings_file;
mod remote;
mod repo_lanes;
mod reservations;
mod restart_rebase;
mod review;
mod roots;
mod rules_on_edit;
mod run_end;
mod run_tmp;
mod rust_stable;
mod rust_toolchain;
mod rustc_wrapper;
mod sccache;
mod sccache_history;
mod sccache_local;
mod sccache_readings;
mod schema_adds;
mod scratch_board;
mod service_manager;
mod service_program;
mod setup;
mod shared_cache;
mod shells;
mod shot_causes;
mod shot_findings;
mod shot_unconfirmed;
mod shot_warning_calls;
mod shots_cache;
mod shots_check_program;
mod shots_compare_again;
mod shots_compose;
mod shots_declared;
mod shots_in_use;
mod shots_picture;
mod shots_program;
mod shots_unbuilt_base;
mod side_git;
mod simulator;
mod simulator_devices;
mod simulator_lock;
mod simulator_log;
mod simulator_run;
mod sizes;
mod sleeps;
mod spotlight;
mod sql_shape;
mod ssh_sessions;
mod status;
mod step_clones;
mod step_failure;
mod step_meter;
mod step_outcomes;
mod step_store;
mod step_tokens;
mod store_room;
mod swift_packages;
mod system;
mod temp_builds;
mod test_threads;
mod test_times;
#[cfg(test)]
mod testing;
mod text;
mod token;
mod token_place;
mod token_pool;
mod token_pool_job;
mod token_pool_link;
mod token_pool_serve;
mod token_pool_service;
mod token_request;
mod tool;
mod trash;
mod tree_state;
mod trees;
mod ui_test_settings;
mod units;
mod unlanded;
mod usage;
mod waits;
mod warm;
mod web_picture;
mod whole_file;
mod window_lock;
mod work_tokens;
mod worktree;
mod worktree_movement;
mod worktree_removal;
mod xcode;
mod xcode_cache;
mod xcode_toolchain;

use std::process::ExitCode;

use command::{Command, Parsed};
use fail::{Fail, Result};
use install_gate::Stores;
use places::{Places, Rules};

fn main() -> ExitCode {
    let code = run_program();
    output::finish();
    code
}

fn run_program() -> ExitCode {
    let mut argv = std::env::args_os();
    let program = argv.next().unwrap_or_default();
    let args: Vec<std::ffi::OsString> = argv.collect();
    // Wrappers start `builds token` for each compile, so nothing else of
    // builds' start-up runs before it.
    if let [word, rest @ ..] = args.as_slice()
        && word == token::COMMAND
    {
        let code = token::run(rest);
        output::finish();
        std::process::exit(code);
    }
    // builds installs each Rust toolchain itself, under a lock, so rustup
    // installs none for this command or for anything it starts
    // (rust_toolchain.rs).
    // SAFETY: no other thread runs yet, so none reads the environment while
    // set_var writes it.
    unsafe { std::env::set_var(rust_toolchain::AUTO_INSTALL_VARIABLE, "0") };
    let system = system::System::from_env();
    // NativeLink runs `builds host can-show-windows` before every action a
    // display worker is offered, with no environment, so it reads the
    // screen and nothing else (host_display.rs).
    let can_show_windows = command::Command::Host(command::host::CanShowWindows).words()[0];
    if args.len() == can_show_windows.len()
        && args
            .iter()
            .zip(can_show_windows)
            .all(|(arg, word)| *arg == *word)
    {
        let code = match &system {
            Ok(system) => host_display::cmd_can_show_windows(system),
            Err(error) => {
                output::note(error.to_string());
                2
            }
        };
        output::finish();
        return ExitCode::from(code);
    }
    if let [word, pid, what] = args.as_slice()
        && word == awake::HOLD_COMMAND
    {
        return match system.and_then(|system| hold_awake(&system, pid, what)) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => exit_code_after(awake::HOLD_COMMAND, error),
        };
    }
    if let [word, program, ssh_args @ ..] = args.as_slice()
        && word == ssh_sessions::COMMAND
    {
        return match ssh_sessions::run_holding(program, ssh_args) {
            Ok(code) => ExitCode::from(code.clamp(0, 255) as u8),
            Err(error) => exit_code_after(ssh_sessions::COMMAND, error),
        };
    }
    if let [word, rest @ ..] = args.as_slice()
        && word == step_store::COMMAND
    {
        return match step_store::run_command(rest) {
            Ok(code) => ExitCode::from(code.clamp(0, 255) as u8),
            Err(error) => exit_code_after(step_store::COMMAND, error),
        };
    }
    if let [word, rest @ ..] = args.as_slice()
        && word == rustc_wrapper::compile_mirror::COMMAND
    {
        return match rustc_wrapper::compile_mirror::run_command(rest) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => exit_code_after(rustc_wrapper::compile_mirror::COMMAND, error),
        };
    }
    if let [word, worktree] = args.as_slice()
        && word == host_guard::COMMAND
    {
        let held = Places::from_env().and_then(|places| {
            host_guard::hold(
                &places,
                std::path::Path::new(worktree),
                &mut std::io::stdin().lock(),
                &mut output::answer_handle(),
            )
        });
        return match held {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => exit_code_after(host_guard::COMMAND, error),
        };
    }
    if let Some(code) = links::run_as(&program, &args) {
        return code;
    }
    let args: Vec<String> = match std::env::args_os()
        .skip(1)
        .map(|arg| arg.into_string())
        .collect()
    {
        Ok(args) => args,
        Err(arg) => {
            output::note(format!(
                "an argument is not UTF-8: {}",
                arg.to_string_lossy()
            ));
            return ExitCode::from(1);
        }
    };
    let (args, agent) = match ack::agent::take_flag(&args) {
        Ok(args) => args,
        Err(fail) => {
            return exit_code_after(command_of(&args), fail);
        }
    };
    let session = ack::agent::Session::from_env(agent);
    let system = match system {
        Ok(system) => system,
        Err(fail) => return exit_code_after(command_of(&args), fail),
    };
    if let Err(fail) =
        Places::from_env().and_then(|places| db::learn_installed_program(&places.home))
    {
        return exit_code_after(command_of(&args), fail);
    }
    run_command(&args, session, &system)
}

fn run_command(args: &[String], session: ack::agent::Session, system: &system::System) -> ExitCode {
    let Some(first) = args.first() else {
        output::answer(&*help::HELP);
        return ExitCode::from(2);
    };
    let parsed = match Command::parse(args) {
        Ok(parsed) => parsed,
        Err(fail) => return exit_code_after(first, fail),
    };
    let command = parsed.command;
    let words = match args::Args::of(command, parsed.rest) {
        Ok(words) => words,
        Err(fail) => return exit_code_after(first, fail),
    };
    let project = match project_flag::Flag::of(&words) {
        Ok(project) => project,
        Err(fail) => return exit_code_after(first, fail),
    };
    let nested = std::env::var_os(ack::PASSED).is_some();
    let _uses = match enter_stores(command, args) {
        Ok(held) => held,
        Err(fail) => return exit_code_after(first, fail),
    };
    if let Err(fail) = Places::from_env().and_then(|places| {
        ack::gate(&places, &session, &words, project.project())?;
        match &project {
            // Refuses a name that no project has, which the command itself
            // would never look at. A command that takes no use of the stores
            // opens none: `install` runs on stores of an older schema.
            project_flag::Flag::Unread(project) if command.stores() != Stores::Storeless => {
                lists::store::Store::named(&places, project)?
                    .repos()
                    .map(drop)
            }
            _ => Ok(()),
        }
    }) {
        return exit_code_after(first, fail);
    }
    if let Err(fail) = claimed_branch::gate(command, nested, &session) {
        return exit_code_after(first, fail);
    }
    // Held until the command ends, the measuring of what it wrote included.
    let _awake = match awake_for(system, &parsed) {
        Ok(held) => held,
        Err(fail) => return exit_code_after(first, fail),
    };
    // Held until the command ends: dropping it deletes the run's temporary
    // folder.
    let _tmp = match Places::from_env().and_then(|places| run_tmp::enter(&places, command)) {
        Ok(held) => held,
        Err(fail) => return exit_code_after(first, fail),
    };
    let changed = roots::Changed::default();
    let result = run(&words, session, &changed, system);
    // The roots the command changed are measured whether it succeeded or
    // not: a failed build left what it wrote.
    if let Ok(places) = Places::from_env() {
        changed.record(&places);
    }
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(fail) => exit_code_after(first, fail),
    }
}

/// Keeps this Mac awake while <parsed> runs, when it runs work
/// (`Command::keeps_awake`).
fn awake_for(
    system: &system::System,
    parsed: &Parsed<'_, String>,
) -> Result<Option<awake::KeepAwake>> {
    if !parsed.command.keeps_awake() {
        return Ok(None);
    }
    let what = parsed
        .named
        .iter()
        .chain(parsed.rest)
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join(" ");
    awake::KeepAwake::while_working(&system.power(), &what).map(Some)
}

/// `builds __hold-awake <pid> <what>` (`awake::hold_while`), which a job's
/// script runs on a host, and `builds __hold-awake stdin <what>`
/// (`awake::hold_until_input_ends`), which a build's connection to a host
/// runs.
fn hold_awake(
    system: &system::System,
    pid: &std::ffi::OsStr,
    what: &std::ffi::OsStr,
) -> Result<()> {
    if pid == awake::UNTIL_INPUT_ENDS {
        return awake::hold_until_input_ends(
            &system.power(),
            &what.to_string_lossy(),
            &mut std::io::stdin().lock(),
            &mut output::answer_handle(),
        );
    }
    let Some(pid) = pid.to_str().and_then(|pid| pid.parse().ok()) else {
        crate::fail!(
            "{} takes a process id or {}",
            awake::HOLD_COMMAND,
            awake::UNTIL_INPUT_ENDS
        );
    };
    awake::hold_while(&system.power(), pid, &what.to_string_lossy())
}

/// The command that <args> name: the first word that is not `--agent ID`, ""
/// when there is none.
fn command_of(args: &[String]) -> &str {
    ack::agent::without_flag(args)
        .first()
        .copied()
        .unwrap_or("")
}

/// The exit code of `builds <command>` after it failed with <fail>: the
/// code the failure names, else `failure_code` of the command.
fn exit_code_after(command: &str, fail: Fail) -> ExitCode {
    match fail {
        Fail::Exit(code) => ExitCode::from(code.clamp(0, 255) as u8),
        failure => {
            output::note(failure.text());
            ExitCode::from(failure_code(command))
        }
    }
}

/// The exit code of a command that fails with a message. The hook that gives
/// an agent its rules exits with 2, which Claude Code answers by stopping the
/// edit and showing the agent the message; any other code lets the edit go
/// ahead, and the agent never learns that its rules are missing.
fn failure_code(command: &str) -> u8 {
    if command == "rules-on-edit" { 2 } else { 1 }
}

/// Takes the use of the stores that <command> needs before it runs
/// (`Command::stores`). <args> is the command line after the program.
/// Returns the state use the command holds for its life, when it reads the
/// stored state or is an app build lane (`Command::reads_state`), and the use
/// it holds for its life, or None when the command takes a use per store
/// connection, takes none, or runs under a holder's use. A command that
/// waited at a closed connections or commands gate runs the program at the
/// same path in its place, with the same arguments.
///
/// Every command but those that hold a use for their life writes in short
/// transactions, or runs under a holder's use: `builds cargo` records a run
/// only for a hook check, under the hook run's use. An app build's lane
/// records its run after long work too, under its app build's use, which an
/// install that moves the stores waits for. A landing records
/// its run after long work, and holds its use from its start until it has
/// written that record, then ends it before it fast-forwards the main
/// checkout, whose post-merge hook may run an install (land.rs).
/// The state use a command holds for its life (install_gate.rs
/// `enter_state`), or an app build's use (`enter_app_build`), and the use it
/// holds for its life of the stores.
type Held = (Option<install_gate::Use>, Option<install_gate::Use>);

fn enter_stores(command: Command, args: &[String]) -> Result<Held> {
    let stores = command.stores();
    if stores == Stores::Storeless {
        return Ok((None, None));
    }
    let places = Places::from_env()?;
    if std::env::var_os(install_gate::VARIABLE).is_some() {
        return Ok((None, None));
    }
    let pid = std::process::id();
    let (what, since) = (args.join(" "), text::clock());
    // An app build holds an app build's use, which an install that changes
    // the format waits for with only the app builds gate closed; its apps'
    // builds run under it, as does every builds command its steps run. The
    // person's `builds build-app` holds one too.
    let app_build = matches!(
        command,
        Command::AppBuild(command::app_build::Build) | Command::BuildApp
    );
    let state = if (command.reads_state() || app_build)
        && std::env::var_os(install_gate::STATE_VARIABLE).is_none()
    {
        let entered = if app_build {
            install_gate::enter_app_build(&places, pid, &what, &since)?
        } else {
            install_gate::enter_state(&places, pid, &what, &since, &mut |line| output::note(line))?
        };
        let (held, holder) = match entered {
            install_gate::Entered::RunAgain => return Err(install_gate::run_again()),
            install_gate::Entered::Start(install_gate::StateEntry::Use(held)) => {
                (Some(held), pid as i32)
            }
            install_gate::Entered::Start(install_gate::StateEntry::Covered(holder)) => {
                (None, holder)
            }
        };
        // SAFETY: no other thread runs yet, so none reads the environment
        // while set_var writes it. Every builds command this one starts runs
        // under the state use.
        unsafe { std::env::set_var(install_gate::STATE_VARIABLE, holder.to_string()) };
        held
    } else {
        None
    };
    match stores {
        Stores::Storeless => unreachable!("a command that takes no use returned above"),
        Stores::PerConnection => {
            match install_gate::PerConnection::enter(places, pid, &what, &since, &mut |line| {
                output::note(line)
            })? {
                install_gate::Entered::Start(uses) => install_gate::use_per_connection(uses),
                install_gate::Entered::RunAgain => return Err(install_gate::run_again()),
            }
            Ok((state, None))
        }
        Stores::ForLife => {
            match install_gate::enter_for_life(&places, pid, &what, &since, &mut |line| {
                output::note(line)
            })? {
                install_gate::Entered::Start(held) => {
                    // SAFETY: as above.
                    unsafe { std::env::set_var(install_gate::VARIABLE, pid.to_string()) };
                    Ok((state, Some(held)))
                }
                install_gate::Entered::RunAgain => Err(install_gate::run_again()),
            }
        }
    }
}

/// The sources this program is built from, as a tar archive (build.rs):
/// `builds host setup` builds them on a Linux host.
pub const SOURCE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/source.tar"));

/// The path of this program.
pub fn this_program() -> Result<std::path::PathBuf> {
    use fail::Context;
    std::env::current_exe().context(|| "finding this program".to_string())
}

/// `builds <hash>`: the hash of the sources this program is built from
/// (build.rs), the same for every OS's build of them.
pub fn version() -> String {
    format!("builds {}", env!("BUILDS_SOURCE"))
}

/// Runs the command of <args>.
fn run(
    args: &args::Args,
    session: ack::agent::Session,
    changed: &roots::Changed,
    system: &system::System,
) -> Result<()> {
    use Command::*;
    use command::*;
    let command = args.command();
    if command.runs_steps() {
        python::use_new_python(&Places::from_env()?)?;
    }
    // A tool in the caller's environment as it is.
    let as_called = |session| -> Result<tool::Tool> {
        tool::Tool::new(
            Places::from_env()?,
            Rules::from_env()?,
            this_program()?,
            session,
            changed.clone(),
            system.clone(),
        )
    };
    // A tool for a command that runs git in checkouts other than the one it
    // runs in, and sorts names as the caller does.
    let tool = |session| -> Result<tool::Tool> {
        checkout::drop_git_local_env()?;
        text::use_callers_collation();
        as_called(session)
    };
    // Runs <command> with a tool and the tool's ssh.
    let with_ssh =
        |session, command: &dyn Fn(&tool::Tool, &crate::host::Ssh) -> Result<()>| -> Result<()> {
            let tool = tool(session)?;
            command(&tool, &tool.ssh())
        };
    let cwd = crate::args::current_dir;
    let out = &mut output::answer_handle();
    match command {
        // These run in the caller's environment as it is, which cargo and
        // Bazel inherit; each asks git about its checkout without changing it.
        Bazel => bazel::cmd_bazel(args),
        Affected => affected::cmd_affected(args),
        Cargo => cargo::cmd_cargo(system, args.positional()),
        Run => Err(bazel::no_longer_builds(
            "run",
            "; a command that uses many cores runs as itself, since no token pool counts cores",
        )),
        Lake => Err(bazel::no_longer_builds("lake", "")),
        Token => unreachable!("main runs `builds token` before any other start-up"),
        Version => {
            output::answer_line(version());
            Ok(())
        }
        Programs => programs::cmd_programs(&Places::from_env()?, system, args),
        TokenPool(pool::Serve) => {
            let places = Places::from_env()?;
            let log = places
                .home
                .join(token_pool::log_file(host_platform::Os::here()));
            token_pool_serve::serve(&places, &log)
        }
        TokenPool(pool::Join) => token_pool_job::cmd_join(&Places::from_env()?, args),
        TokenPool(pool::Jobs) => token_pool_serve::cmd_jobs(&Places::from_env()?),
        TokenPool(pool::Size) => {
            token_pool_service::cmd_size(&Places::from_env()?, system, args.positional())
        }
        TokenPool(pool::Place) => token_place::cmd_place(&Places::from_env()?, args),
        Checks(checks::Run) => checks_run::cmd_run(
            crate::checks::Machine {
                places: &Places::from_env()?,
                system,
            },
            args,
        ),
        Checks(checks::Whole) => checks_run::cmd_whole(
            crate::checks::Machine {
                places: &Places::from_env()?,
                system,
            },
            args,
        ),
        Checks(checks::Stats) => checks_run::stats(args),
        Checks(checks::List) => checks_run::cmd_list(
            crate::checks::Machine {
                places: &Places::from_env()?,
                system,
            },
            args,
        ),
        Checks(checks::Changelog) => changelog_check::cmd(),
        Checks(checks::Tests) => checks_run::cmd_tests(
            crate::checks::Machine {
                places: &Places::from_env()?,
                system,
            },
            args,
        ),
        Waits => waits::cmd_waits(args),
        InstallHook => install_hook::cmd_install_hook(args),
        Simulator => simulator_run::cmd_simulator(&Places::from_env()?, system, args),
        AppBuild(app_build::Build) => crate::app_build::cmd_app_build(&as_called(session)?, args),
        AppBuild(app_build::LandingCoverage) => {
            crate::app_landing::cmd_landing_coverage(&Places::from_env()?, args)
        }
        AppBuild(app_build::DropShots) => {
            crate::app_shots_drop::cmd_drop_shots(&as_called(session)?, args)
        }
        Shots(shots::Picture) => shots_picture::cmd(&as_called(session)?, args),
        Shots(shots::WarningCall) => shot_warning_calls::cmd_call(&as_called(session)?, args),
        Shots(shots::WarningCalls) => shot_warning_calls::cmd_calls(&Places::from_env()?, args),
        Shots(shots::Findings) => shot_findings::cmd_findings(&Places::from_env()?, args),
        Shots(shots::CheckProgram) => shots_check_program::cmd(&Places::from_env()?, args),
        Shots(shots::Checker) => shots_program::cmd_checker(&Places::from_env()?, args),
        Web(web::Picture) => web_picture::cmd(&Places::from_env()?, system, args),
        Brief => brief::cmd_brief(&crate::review::default_rules_root()?, args),
        Ack => ack::cmd_ack(&Places::from_env()?, &session, args),
        Agent(agent::Start) => ack::agent::cmd_start(&Places::from_env()?),
        RulesOnEdit => rules_on_edit::cmd_rules_on_edit(
            &Places::from_env()?,
            &crate::review::default_rules_root()?,
        ),
        Help => match help::lookup(args.positional()) {
            Ok(text) => {
                output::answer(text);
                Ok(())
            }
            Err(why) => fail!("{why}"),
        },
        Setup => with_ssh(session, &|tool, ssh| setup::cmd_setup(tool, ssh, args)),
        New => with_ssh(session, &|tool, ssh| worktree::cmd_new(tool, ssh, args)),
        Retire => worktree::cmd_retire(&tool(session)?, args),
        Discard => discard::cmd_discard(&tool(session)?, args, &cwd()?),
        Main(main_sync::Sync) => main_checkout::cmd_sync(&tool(session)?, args, &cwd()?),
        Land => land::cmd_land(&tool(session)?, args),
        Review(review) => crate::review::cmd_review(&tool(session)?, review, args),
        Judge(judge::Listen) => crate::review::judge::cmd_listen(&tool(session)?, args),
        Coordinator(coordinator::Listen) => crate::coordinator::cmd_listen(&tool(session)?, args),
        Claim => {
            let tool = tool(session)?;
            claim::cmd_claim(&tool.places, args, tool.now)
        }
        Note => {
            let tool = tool(session)?;
            claim::cmd_note(&tool.places, args, tool.now)
        }
        Release => claim::cmd_release(&tool(session)?.places, args),
        BuildApp => build_app::cmd_build_app(&tool(session)?, args),
        Status => {
            let mut tool = tool(session)?;
            let ssh = tool.ssh();
            status::cmd_status(&mut tool, &ssh, args)
        }
        Prune => cleanup::cmd_prune(&tool(session)?, args),
        Cleanup => cleanup::cmd_cleanup(&tool(session)?, args),
        Install => install::cmd_install(&tool(session)?, args.switch("after-app-builds")),
        Units(units::GitCheckouts) => crate::units::cmd_git_checkouts(args),
        Du => usage::cmd_du(args),
        Fix => fix::cmd_fix(&tool(session)?, args),
        Lists(command) => crate::lists::cmd_lists(&tool(session)?, command, args),
        Decision(command) => crate::lists::cmd_decision(&tool(session)?, command, args),
        Design(command) => crate::lists::cmd_design(&tool(session)?, command, args),
        Question(command) => {
            crate::lists::question_command::cmd_question(&tool(session)?, command, args)
        }
        Agent(agent::Run) => agent_command::run(&tool(session)?, args, &cwd()?, out),
        Agent(agent::Resume) => agent_command::resume(&tool(session)?, args, &cwd()?, out),
        Agent(agent::List) => agent_list::list(&tool(session)?, args, &cwd()?, out),
        Agent(agent::Record) => agent_command::record(&tool(session)?, args, &cwd()?),
        Agent(agent::Show) => agent_list::show(&tool(session)?, args, &cwd()?, out),
        Item(command) => with_ssh(session, &|tool, ssh| {
            crate::lists::cmd_item(tool, ssh, command, args)
        }),
        Next => crate::lists::cmd_next(&tool(session)?, args),
        Pause => pause::cmd_pause(&tool(session)?.places, args, &cwd()?),
        Resume => pause::cmd_resume(&tool(session)?.places, args, &cwd()?),
        Area(command) => crate::lists::cmd_area(&tool(session)?, command, args),
        Dashboard(dashboard::Serve) => {
            ack::agent::clear_for_daemon();
            daemon::cmd_dashboard(&tool(session)?, args)
        }
        Dashboard(dashboard::Stage) => {
            ack::agent::clear_for_daemon();
            daemon::stage::cmd_stage(args)
        }
        Host(host::Add) => with_ssh(session, &|tool, ssh| crate::host::cmd_add(tool, ssh, args)),
        Host(host::Setup) => with_ssh(session, &|tool, ssh| {
            crate::host::cmd_setup(tool, ssh, args)
        }),
        Host(host::SetupHere) => crate::host::cmd_setup_here(&tool(session)?, args),
        Host(host::List) => with_ssh(session, &|tool, ssh| crate::host::cmd_list(tool, ssh)),
        Host(host::Cache) => crate::host::cmd_cache(&tool(session)?),
        Host(host::Remove) => crate::host::cmd_remove(&tool(session)?, args),
        Host(host::Simulators) => crate::host::cmd_simulators(&tool(session)?, args),
        Host(host::ClearXcode) => crate::host::cmd_clear_xcode(&tool(session)?, args),
        Host(host::CacheServer) => crate::shared_cache::cmd_cache_server(&tool(session)?, args),
        Host(host::AlertsEnd) => {
            with_ssh(session, &|tool, ssh| host_alerts::cmd_end(tool, ssh, args))
        }
        Host(host::CanShowWindows) => {
            unreachable!("main runs `builds host can-show-windows` before any other start-up")
        }
        Remote(remote::Run) => with_ssh(session, &|tool, ssh| {
            crate::remote::cmd_run(tool, ssh, args)
        }),
        Remote(remote::Step) => with_ssh(session, &|tool, ssh| {
            crate::remote::cmd_step(tool, ssh, args)
        }),
        Command::Tool => with_ssh(session, &|tool, ssh| {
            built_tools::cmd_tool(&tool.places, ssh, args)
        }),
        Toolchain => rust_toolchain::cmd_toolchain(&Places::from_env()?, system, args),
    }
}
