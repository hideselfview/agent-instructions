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

mod command;
mod fail;
mod output;
mod text;
mod worker_action;

/// Declares <item>s on macOS alone: on Linux the program runs only `builds
/// worker-action` and `builds version`.
macro_rules! macos_only {
    ($($item:item)*) => {
        $(#[cfg(target_os = "macos")]
        $item)*
    };
}

macos_only! {
    mod ack;
    mod affected;
    mod agent_command;
    mod agent_end;
    mod agent_launch;
    mod agent_list;
    mod agent_prompt;
    mod agent_prune;
    mod agent_record;
    mod agent_stream;
    mod args;
    mod awake;
    mod bazel;
    mod bazel_checks;
    mod bazel_client;
    mod bazel_diff;
    mod bazel_events;
    mod bazel_outputs;
    mod branch_end;
    mod brief;
    #[cfg(test)]
    #[path = "../build_source.rs"]
    mod build_source;
    #[cfg(test)]
    #[path = "build_source_tests.rs"]
    mod build_source_tests;
    mod cache_entries;
    mod capped_store;
    mod card_profile;
    mod card_state;
    mod changelog_check;
    mod checkout;
    mod child_input;
    mod claim;
    mod claimed_branch;
    mod claude_sessions;
    mod cleanup;
    mod cleanup_service;
    mod clock;
    mod cloud_worker;
    mod comment_change;
    mod comments;
    mod coordinator;
    mod core_foundation;
    mod daemon;
    mod db;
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
    mod finding_totals;
    mod fix;
    mod fix_log;
    mod fix_ran;
    mod fix_timing;
    mod fixes;
    mod flock;
    mod floor;
    mod free_worktrees;
    mod fsevents_log;
    mod fseventsd;
    mod git;
    mod glob;
    mod group_run;
    mod health;
    mod held_connection;
    mod help;
    mod host;
    mod host_alerts;
    mod host_chrome;
    mod host_dialog;
    mod host_display;
    mod host_hold;
    mod host_installed;
    mod host_lock;
    mod host_memory;
    mod host_platform;
    mod host_sample;
    mod host_scan;
    mod host_setting_stack;
    mod host_setup;
    mod inbox;
    mod install;
    mod install_gate;
    mod install_hook;
    mod install_pending;
    mod job_claim;
    mod kept;
    mod kqueue;
    mod land;
    mod land_run;
    mod land_stop;
    mod land_turns;
    mod lane;
    mod links;
    mod listener;
    mod lists;
    mod lock_wake;
    mod main_checkout;
    mod measuring;
    mod merged_command;
    mod migrate;
    mod model_tier;
    mod nativelink_admin;
    mod nativelink_queue;
    mod nativelink_server;
    mod nativelink_service;
    mod nativelink_workers;
    mod orphans;
    mod owned_tree;
    mod pause;
    mod percentile;
    mod places;
    mod priority;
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
    mod repo_contents;
    mod repo_lanes;
    mod restart_rebase;
    mod retired_services;
    mod review;
    mod rules_on_edit;
    mod run_end;
    mod run_tmp;
    mod rust_stable;
    mod schema_adds;
    mod scratch_board;
    mod service_manager;
    mod service_program;
    mod shared_caches;
    mod shells;
    mod shot_causes;
    mod shot_findings;
    mod shot_unconfirmed;
    mod shot_warning_calls;
    mod shots_cache;
    mod shots_check_program;
    mod shots_compare_again;
    mod shots_config;
    mod shots_declared;
    mod shots_design;
    mod shots_drop;
    mod shots_environment;
    mod shots_in_use;
    mod shots_landing;
    mod shots_picture;
    mod shots_program;
    mod shots_records;
    mod shots_take;
    mod side_git;
    mod simulator;
    mod simulator_devices;
    mod simulator_lock;
    mod simulator_log;
    mod simulator_run;
    mod spotlight;
    mod sql_shape;
    mod ssh_sessions;
    mod stall;
    mod status;
    mod store_room;
    mod system;
    #[cfg(test)]
    mod testing;
    mod tool;
    mod trash;
    mod ui_test_settings;
    mod units;
    mod unlanded;
    mod usage;
    mod web_picture;
    mod whole_file;
    mod whole_repo;
    mod worker_precondition;
    mod worktree;
    mod worktree_movement;
    mod worktree_removal;
    mod xcode;
}

use std::process::ExitCode;

#[cfg(target_os = "macos")]
use command::{Command, Parsed};
#[cfg(target_os = "macos")]
use fail::{Fail, Result};
#[cfg(target_os = "macos")]
use install_gate::Stores;
#[cfg(target_os = "macos")]
use places::{Places, Rules};

fn main() -> ExitCode {
    let code = run_program();
    output::finish();
    code
}

/// `builds worker-action` runs the action and `builds version` names the
/// build; any other command needs macOS and fails, naming itself.
#[cfg(not(target_os = "macos"))]
fn run_program() -> ExitCode {
    let args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    if let [word, rest @ ..] = args.as_slice()
        && word == worker_action::COMMAND
    {
        return ExitCode::from(worker_action::run(rest));
    }
    let args: Vec<String> = args
        .iter()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    let words = command::without_flag(&args);
    if words == ["version"] {
        output::answer_line(version());
        return ExitCode::SUCCESS;
    }
    let named = command::Command::of(&words)
        .map_or_else(|| words.join(" "), |parsed| parsed.named.join(" "));
    output::note(format!(
        "builds {named} runs on macOS only: on Linux, builds runs `builds worker-action` and `builds version`"
    ));
    ExitCode::from(1)
}

#[cfg(target_os = "macos")]
fn run_program() -> ExitCode {
    let args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    // A NativeLink worker starts `builds worker-action` for each action, whose
    // environment nothing of builds' start-up may add to (worker_action.rs).
    if let [word, rest @ ..] = args.as_slice()
        && word == worker_action::COMMAND
    {
        return ExitCode::from(worker_action::run(rest, system::System::from_env()));
    }
    // NativeLink runs `builds worker-precondition` before every action a
    // worker is offered, with no environment (worker_precondition.rs).
    if let [word, rest @ ..] = args.as_slice()
        && word == worker_precondition::COMMAND
    {
        let code = worker_precondition::run(rest, system::System::from_env());
        output::finish();
        return ExitCode::from(code);
    }
    let system = system::System::from_env();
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

#[cfg(target_os = "macos")]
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
    if let Err(fail) = measuring::gate(command, nested, words.positional(), &session) {
        return exit_code_after(first, fail);
    }
    if let Err(fail) = whole_repo::gate(command, words.positional(), &session) {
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
    let result = run(&words, session, system);
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(fail) => exit_code_after(first, fail),
    }
}

/// Keeps this Mac awake while <parsed> runs, when it runs work
/// (`Command::keeps_awake`).
#[cfg(target_os = "macos")]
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
#[cfg(target_os = "macos")]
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
#[cfg(target_os = "macos")]
fn command_of(args: &[String]) -> &str {
    command::without_flag(args).first().copied().unwrap_or("")
}

/// The exit code of `builds <command>` after it failed with <fail>: the
/// code the failure names, else `failure_code` of the command.
#[cfg(target_os = "macos")]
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
#[cfg(target_os = "macos")]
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
/// transactions, or runs under a holder's use. A landing records
/// its run after long work, and holds its use from its start until it has
/// written that record, then ends it before it fast-forwards the main
/// checkout, whose post-merge hook may run an install (land.rs).
/// The state use a command holds for its life (install_gate.rs
/// `enter_state`), and the use it holds for its life of the stores.
#[cfg(target_os = "macos")]
type Held = (Option<install_gate::Use>, Option<install_gate::Use>);

#[cfg(target_os = "macos")]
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
    let state = if command.reads_state() && std::env::var_os(install_gate::STATE_VARIABLE).is_none()
    {
        let entered =
            install_gate::enter_state(&places, pid, &what, &since, &mut |line| output::note(line))?;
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

/// The path of this program.
#[cfg(target_os = "macos")]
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
#[cfg(target_os = "macos")]
fn run(args: &args::Args, session: ack::agent::Session, system: &system::System) -> Result<()> {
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
    let rules = Rules::from_env()?;
    let room = cleanup::Room {
        system,
        rules: &rules,
        now: clock::now(),
    };
    match command {
        // These run in the caller's environment as it is, which cargo and
        // Bazel inherit; each asks git about its checkout without changing it.
        Bazel => bazel::cmd_bazel(room, args),
        WorkerAction => {
            unreachable!("main runs `builds worker-action` before any other start-up")
        }
        WorkerPrecondition => {
            unreachable!("main runs `builds worker-precondition` before any other start-up")
        }
        Version => {
            output::answer_line(version());
            Ok(())
        }
        Checks(checks::Run) => bazel_checks::cmd_run(room, args),
        Checks(checks::Changelog) => changelog_check::cmd(),
        InstallHook => install_hook::cmd_install_hook(args),
        Simulator => simulator_run::cmd_simulator(&Places::from_env()?, system, args),
        Shots(shots::Take) => shots_take::cmd(&as_called(session)?, args),
        Shots(shots::Picture) => shots_picture::cmd(&as_called(session)?, args),
        Shots(shots::WarningCall) => shot_warning_calls::cmd_call(&as_called(session)?, args),
        Shots(shots::WarningCalls) => shot_warning_calls::cmd_calls(&Places::from_env()?, args),
        Shots(shots::Findings) => shot_findings::cmd_findings(&Places::from_env()?, args),
        Shots(shots::CheckProgram) => shots_check_program::cmd(&Places::from_env()?, room, args),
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
        New => worktree::cmd_new(&tool(session)?, args),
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
        Status => {
            let mut tool = tool(session)?;
            let ssh = tool.ssh();
            status::cmd_status(&mut tool, &ssh, args)
        }
        Prune => cleanup::cmd_prune(&tool(session)?, args),
        Cleanup => cleanup::cmd_cleanup(&tool(session)?, args),
        Install => install::cmd_install(&tool(session)?, args.switch("waiter")),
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
        Item(command) => crate::lists::cmd_item(&tool(session)?, command, args),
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
        CloudWorker(command) => with_ssh(session, &|tool, ssh| {
            crate::cloud_worker::cmd(tool, ssh, command, args)
        }),
        Host(host::Add) => with_ssh(session, &|tool, ssh| crate::host::cmd_add(tool, ssh, args)),
        Host(host::Setup) => with_ssh(session, &|tool, ssh| {
            crate::host::cmd_setup(tool, ssh, args)
        }),
        Host(host::SetupHere) => crate::host::cmd_setup_here(&tool(session)?, args),
        Host(host::List) => with_ssh(session, &|tool, ssh| crate::host::cmd_list(tool, ssh)),
        Host(host::Remove) => crate::host::cmd_remove(&tool(session)?, args),
        Host(host::Simulators) => crate::host::cmd_simulators(&tool(session)?, args),
        Host(host::CoreShare) => {
            let tool = tool(session)?;
            crate::host::cmd_core_share(&tool, &tool.ssh(), args)
        }
        Host(host::WorkerCache) => {
            let tool = tool(session)?;
            crate::host::cmd_worker_cache(&tool, &tool.ssh(), args)
        }
        Host(host::NativelinkServer) => crate::nativelink_server::cmd(&tool(session)?, args),
        Host(host::AlertsEnd) => {
            with_ssh(session, &|tool, ssh| host_alerts::cmd_end(tool, ssh, args))
        }
    }
}
