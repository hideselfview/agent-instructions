//! Where a crate's compile runs: on this host with a core token of its job,
//! or on another Mac that its cargo run offers (remote_compile.rs), when the
//! compile may go there and this host's pool has no token free for it.
//!
//! With a token free here, or no offer, the compile takes its token here as
//! every compile does (token_request.rs). Otherwise it waits for a token
//! here and on each offered host at once and runs where it would finish
//! first (remote_compile.rs `plan`, token_place.rs `place_among`). A compile
//! that a host did not take, or that failed there, runs here, and one line
//! on stderr says why: rustc there may lack a file the compile reads that
//! its last compile here did not name.

use std::ffi::OsString;
use std::io::Write;
use std::path::Path;

use super::compile_record::{self, Compile, Key};
use super::remote_compile::{self, Offer, Plan};
use crate::fail::Result;
use crate::output::note;

/// Where `take_or_send` put the compile.
pub enum Took {
    /// It runs here, holding this token of its job (none with no pool).
    Here(Option<crate::token_request::Held>),
    /// It ran on another host and passed, its outputs are here, and this is
    /// what rustc printed there, which the wrapper has printed.
    Sent(super::compile_hits::Printed),
}

/// Places the compile of <args> (the compiler, then rustc's arguments) in
/// <folder>, of the job whose FIFO is <fifo> and whose crate's records under
/// <records> are by <key>, in the wrapper's <process> (the module's doc).
pub fn take_or_send(
    args: &[OsString],
    folder: &Path,
    fifo: &Path,
    (key, records): (Option<&Key>, Option<&Path>),
    store: Option<&Path>,
    process: &super::Process,
) -> Result<Took> {
    let env = |name: &str| process.var(name);
    let want = crate::token_request::one_token(&env);
    let here = || Ok(Took::Here(crate::token_request::take(fifo, &want)?));
    let (Some(offer), Some(key), Some(records)) = (Offer::from_env(&env)?, key, records) else {
        return here();
    };
    // With a token free here the compile takes it, and reads nothing more.
    let Some(socket) = crate::token_pool::socket_of_fifo(fifo) else {
        return here();
    };
    let Some(now) = crate::token_pool_serve::jobs(&socket)? else {
        return here();
    };
    let spare = crate::host_spare::Spare::of(&now);
    if spare.score() > 0 {
        return here();
    }
    let compiles = match compile_record::read(records, key) {
        Ok(compiles) => compiles,
        Err(error) => {
            note(format!(
                "builds-rustc: {}, so the compile stays here",
                error.text()
            ));
            return here();
        }
    };
    let Ok(plan) = remote_compile::plan(args, folder, &env, &offer, &compiles)? else {
        return here();
    };
    let variables = match remote_compile::sent_variables(process.variables.iter().cloned()) {
        Ok(variables) => variables,
        Err(why) => {
            note(format!(
                "builds-rustc: the compile of {} stays here: {why}",
                key.text()
            ));
            return here();
        }
    };
    let places = &process.places;
    let ssh = crate::system::System::from_setting(env(crate::system::VARIABLE).as_deref())?
        .ssh(&places.root);
    let hosts = offer
        .hosts
        .iter()
        .map(|name| crate::host::named(places, name))
        .collect::<Result<Vec<_>>>()?;
    let name = crate::token_place::new_name();
    let what = format!("compile of {} for {}", key.text(), offer.what);
    let mut ways = vec![(
        crate::token_place::Way::Request(fifo.to_path_buf(), want.clone(), spare),
        crate::token_place::Extra(plan.here),
    )];
    for (host, there) in hosts.iter().zip(&plan.there) {
        ways.push((
            crate::token_place::way_on(places, &ssh, host, (&name, offer.started_ms, &what))?,
            crate::token_place::Extra(*there),
        ));
    }
    let won =
        match crate::token_place::place_among(ways, (&name, offer.started_ms, &what), &|_| {})? {
            Ok(won) => won,
            Err(gone) => {
                note(format!(
                    "builds-rustc: no pool took the compile of {} ({}), so it waits here",
                    key.text(),
                    gone.join("; ")
                ));
                return here();
            }
        };
    if won.at == 0 {
        return Ok(Took::Here(Some(
            won.held().expect("a request that wins holds its token"),
        )));
    }
    let host = &hosts[won.at - 1];
    let sent = remote_compile::send(
        places,
        &ssh,
        host,
        (&offer, &won.name),
        (args, folder, variables),
        &plan.inputs,
    );
    // The compile's join there ended the placement; this ends what is left
    // of it here.
    drop(won);
    match sent {
        Ok(sent) if sent.ran.code == 0 => {
            arrived(args, (key, records), store, host, &plan, &sent)?;
            Ok(Took::Sent(super::compile_hits::Printed {
                stdout: sent.ran.stdout.into_bytes(),
                stderr: sent.ran.stderr.into_bytes(),
            }))
        }
        Ok(sent) => {
            note(format!(
                "builds-rustc: the compile of {} failed on host {} (exit {}: {}); builds compiles it here",
                key.text(),
                host.name,
                sent.ran.code,
                first_error(&sent.ran.stderr, json_errors(args))
            ));
            here()
        }
        Err(error) => {
            note(format!(
                "builds-rustc: host {} did not compile {}: {}; builds compiles it here",
                host.name,
                key.text(),
                error.text()
            ));
            here()
        }
    }
}

/// Finishes a compile that passed on <host>: prints what rustc printed
/// there, shares its outputs through <store>, records it under <records>
/// and says where it ran.
fn arrived(
    args: &[OsString],
    (key, records): (&Key, &Path),
    store: Option<&Path>,
    host: &crate::host::Host,
    plan: &Plan,
    sent: &remote_compile::Sent,
) -> Result<()> {
    crate::output::child_stdout()
        .write_all(sent.ran.stdout.as_bytes())
        .and_then(|()| crate::output::child_stderr().write_all(sent.ran.stderr.as_bytes()))
        .map_err(|error| {
            crate::fail::Fail::Message(format!("printing what rustc printed: {error}"))
        })?;
    if let Some(store) = store {
        super::clone_store::share(store, &super::outputs(args)?);
    }
    let compile = Compile {
        at_ms: crate::token_pool_job::now_ms(),
        host: host.name.clone(),
        ms: sent.took.as_millis() as u64,
        out_bytes: sent.got_bytes,
        sent_bytes: Some(sent.sent_bytes),
    };
    if let Err(error) = compile_record::add(records, key, &compile) {
        note(format!(
            "builds-rustc: recording the compile: {}",
            error.text()
        ));
    }
    note(format!(
        "builds-rustc: compiled {} on host {} in {:.1} s (here it takes {:.1} s): sent {}, got {}",
        key.text(),
        host.name,
        sent.took.as_secs_f64(),
        plan.here.as_secs_f64(),
        megabytes(sent.sent_bytes),
        megabytes(sent.got_bytes)
    ));
    Ok(())
}

/// Whether rustc's arguments <args> have it print its errors as JSON, as
/// cargo has it do (`--error-format=json`).
fn json_errors(args: &[OsString]) -> bool {
    super::flag_value(args, "--error-format").as_deref() == Some("json")
}

/// The first error in <stderr>, what rustc printed: with <json>, the message
/// of its first diagnostic of level `error`, else its first line that is not
/// empty.
fn first_error(stderr: &str, json: bool) -> String {
    let mut lines = stderr
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty());
    let found = if json {
        lines
            .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
            .find(|diagnostic| diagnostic["level"] == "error")
            .and_then(|diagnostic| diagnostic["message"].as_str().map(str::to_string))
    } else {
        lines.next().map(str::to_string)
    };
    found.unwrap_or_else(|| "rustc printed no error".to_string())
}

/// <bytes> in megabytes, for the line that says where a compile ran.
fn megabytes(bytes: u64) -> String {
    format!("{:.1} MB", bytes as f64 / 1e6)
}

#[cfg(test)]
mod tests {
    use super::first_error;

    /// The line names rustc's first error, from its JSON diagnostics or its
    /// plain text.
    #[test]
    fn a_failed_compile_names_rustcs_first_error() {
        let json = concat!(
            r#"{"$message_type":"diagnostic","message":"unused import","level":"warning"}"#,
            "\n",
            r#"{"$message_type":"diagnostic","message":"cannot find crate `d`","level":"error"}"#,
            "\n",
        );
        assert_eq!(first_error(json, true), "cannot find crate `d`");
        assert_eq!(
            first_error(json.lines().next().unwrap(), true),
            "rustc printed no error"
        );
        assert_eq!(
            first_error("\nerror: linker not found\nmore\n", false),
            "error: linker not found"
        );
        assert_eq!(first_error("", false), "rustc printed no error");
    }
}
