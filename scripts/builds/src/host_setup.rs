//! Setting a Mac host up (`builds host setup`): putting this Mac's `builds`
//! program there, which sets up the host's services (`builds host
//! setup-here`), turning on the settings that UI tests need there
//! (ui_test_settings.rs), turning off Spotlight's indexing of its build
//! volume (spotlight.rs) and leaving it with the one iOS simulator runtime its
//! Xcode builds for (simulator.rs).

use std::path::Path;
use std::process::Stdio;

use crate::fail;
use crate::fail::{Context, Result};
use crate::host::{self, Host, LOCAL, Ssh};
use crate::places::Places;
use crate::tool::Tool;

/// Runs `~/.local/bin/builds <words>` on <host> with its builds root and
/// PATH, and returns what it printed on stdout and stderr, in order. When it
/// fails, the error names the host and holds all of that. <doing> names the
/// step in errors.
pub fn run_builds_there(
    places: &Places,
    ssh: &Ssh,
    host: &Host,
    words: &str,
    doing: &str,
) -> Result<String> {
    ask_builds_there(places, ssh, host, words, doing)?.map_err(fail::Fail::Message)
}

/// `run_builds_there`, with the host's failure apart from this Mac's: the
/// outer error is this Mac's (ssh would not start), and the inner one is the
/// host's (it did not answer, or builds failed there), whose text names the
/// host and holds what builds printed.
pub fn ask_builds_there(
    places: &Places,
    ssh: &Ssh,
    host: &Host,
    words: &str,
    doing: &str,
) -> Result<std::result::Result<String, String>> {
    if host.target.is_none() {
        fail!("{LOCAL} is this Mac, not a host to run builds on over ssh");
    }
    let script = format!(
        "{root}if out=$(\"$HOME/.local/bin/builds\" {words} 2>&1); then printf '%s\\n' \"$out\"; else status=$?; printf '%s\\n' \"$out\" >&2; exit $status; fi",
        root = crate::remote::root_script(host)
    );
    crate::remote::Transport { places, ssh, host }.ask(&script, doing)
}

/// Installs <builds>, this Mac's, on <host> (`install_program`). Then it has
/// that builds run `builds host setup-here` there with the versions whose
/// programs this Mac keeps, which removes the host's folder of each other
/// version that no step holds (programs.rs), installs the host's cleanup
/// service and NativeLink jobs, and unloads the jobs of the build machinery
/// that Bazel replaced (`setup_here_words`). Returns the host's builds root
/// and what setup-here said. `builds install` runs this for every host, so a
/// change of a host's services reaches each host when it lands.
pub fn install_on_host(
    places: &Places,
    system: &crate::system::System,
    ssh: &Ssh,
    host: &Host,
    builds: &Path,
) -> Result<(String, String)> {
    let root = install_program(ssh, host, builds)?;
    let said = run_builds_there(
        places,
        ssh,
        host,
        &setup_here_words(places, system, host)?,
        "setting up",
    )?;
    Ok((root, said))
}

/// The words of `builds host setup-here` for <host>: what its NativeLink
/// worker needs (nativelink_service.rs): its name, the simulator devices builds
/// keeps booted there, its core share, its worker's cache and its place in the service
/// (`Place::of`); and the versions of the programs this Mac keeps. The host keeps the folder of each version of the programs that
/// this Mac keeps, which a build here holds or install just installed
/// (programs.rs), since a lane of that build may run a step there next.
pub fn setup_here_words(
    places: &Places,
    system: &crate::system::System,
    host: &Host,
) -> Result<String> {
    let simulators = crate::simulator_devices::kept_on(places, &host.name)?;
    let share = host::core_share(places, &host.name)?;
    let cache = host::worker_cache_gib(places, &host.name)?;
    let mut setup = format!(
        "host setup-here --worker {} --simulators {simulators} --core-share {share} --worker-cache {cache}",
        host::sh_quote(&host.name)
    );
    setup.push_str(&crate::nativelink_service::Place::of(places, system, &host.name)?.words());
    for version in crate::programs::versions(&places.home)? {
        setup.push(' ');
        setup.push_str(&version);
    }
    Ok(setup)
}

/// Gives the NativeLink workers of <host> what this Mac records for them
/// (`setup_here_words`): installs the service here again for this Mac, and
/// runs `builds host setup-here` on a host, each of which rewrites the config
/// of a worker whose settings changed and reloads that worker once its running
/// actions end (nativelink_service.rs). <doing> names the step in errors.
pub fn set_up_workers(
    places: &Places,
    system: &crate::system::System,
    ssh: &Ssh,
    host: &Host,
    doing: &str,
) -> Result<()> {
    if host.target.is_none() {
        return crate::nativelink_service::install(
            places,
            system,
            &crate::nativelink_service::Here::this_mac(places, system)?,
        );
    }
    let words = setup_here_words(places, system, host)?;
    run_builds_there(places, ssh, host, &words, doing).map(drop)
}

/// Copies <builds>, this Mac's, to `~/.local/bin` on <host>, and creates the
/// host's builds root, which it returns. Each install writes the program
/// under a name of its own and renames it into place, so installs that run at the same time on one host, as two
/// landings' do, each leave a whole program. The repo's own
/// `scripts/build-layout.sh` and `scripts/cargo.sh` find builds there, so a
/// repo's hooks and scripts work on the host as they do here. Every Mac
/// host runs arm64 macOS, as this Mac does, so the same program runs on each.
pub fn install_program(ssh: &Ssh, host: &Host, builds: &Path) -> Result<String> {
    send(
        ssh,
        host,
        "builds",
        &std::fs::read(builds).context(|| format!("reading {}", builds.display()))?,
        &format!(
            "{root}bin=\"$HOME/.local/bin\" && mkdir -p \"$bin\" \"$BUILDS_ROOT\" && part=$(mktemp \"$bin/builds.XXXXXX\") && trap 'rm -f \"$part\"' EXIT && cat > \"$part\" && chmod 755 \"$part\" && mv \"$part\" \"$bin/builds\" && echo \"$BUILDS_ROOT\"",
            root = crate::remote::root_script(host)
        ),
    )
}

/// Runs <script> on <host> with <bytes>, which hold <name>, on its stdin,
/// and returns what it printed on stdout, trimmed.
pub fn send(ssh: &Ssh, host: &Host, name: &str, bytes: &[u8], script: &str) -> Result<String> {
    use std::io::Write;
    let Some(target) = &host.target else {
        fail!("{LOCAL} is this Mac and already has builds");
    };
    let mut child = ssh
        .command(target, script, host::Terminal::None)?
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context(|| format!("running ssh to {}", host.name))?;
    let mut stdin = child
        .stdin
        .take()
        .expect("the command pipes the child's stdin");
    let sent = stdin.write_all(bytes);
    drop(stdin);
    let output = child
        .wait_with_output()
        .context(|| format!("waiting for ssh to {}", host.name))?;
    if !output.status.success() {
        fail!(
            "installing {name} on host {} ({target}) failed ({}): {}",
            host.name,
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    sent.context(|| format!("sending {name} to host {}", host.name))?;
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// `builds host setup <name>`: installs builds on the host
/// (`install_on_host`), then turns on the settings that UI tests need
/// (`ui_test_settings::set_up`), turns off Spotlight's indexing of the build
/// volume (`spotlight::set_up`) and of its file events
/// (`fsevents_log::set_up`), lets the user restart fseventsd through sudo with
/// no password (`fseventsd::set_up`), and leaves it with the one iOS simulator runtime
/// its Xcode builds for (`simulator::set_up`). A sudo command runs only when
/// a person is at this terminal. For this Mac (`local`), the command only
/// does the sudo steps, because `builds install` sets up everything else.
pub fn cmd_setup(tool: &Tool, ssh: &Ssh, name: &str) -> Result<()> {
    use std::io::IsTerminal;
    let Some(host) = host::all(&tool.places)?
        .into_iter()
        .find(|host| host.name == name)
    else {
        fail!("no host named {name} (`builds host list`)");
    };
    let at_terminal = std::io::stdin().is_terminal();
    if let Some(target) = &host.target {
        if let Err(error) = host::read_probe(ssh, Some(target)) {
            fail!("host {name} is not reachable: {error}");
        }
        let (root, said) = install_on_host(&tool.places, &tool.system, ssh, &host, &tool.program)?;
        for line in said.lines() {
            crate::output::answer_line(format!("host {name}: {line}"));
        }
        crate::output::say(format!(
            "installed builds on host {name}, with its builds root in {root}"
        ));
    }
    let said = crate::ui_test_settings::set_up(&tool.places, ssh, &host, at_terminal)?;
    crate::output::say(format!("host {name}: {said}"));
    let said = crate::spotlight::set_up(&tool.places, ssh, &host, at_terminal)?;
    crate::output::say(format!("host {name}: {said}"));
    let said = crate::fsevents_log::set_up(&tool.places, ssh, &host, at_terminal)?;
    crate::output::say(format!("host {name}: {said}"));
    let said = crate::fseventsd::set_up(ssh, &host, at_terminal)?;
    crate::output::say(format!("host {name}: {said}"));
    let transport = crate::remote::Transport {
        places: &tool.places,
        ssh,
        host: &host,
    };
    let said = crate::simulator::set_up(
        &tool.places,
        name,
        at_terminal,
        &crate::simulator::BuildsRoot::of(&tool.places, &host),
        &mut |script, what| transport.capture(script, what),
        &mut |script| host::run_at_terminal(ssh, &host, script),
    )?;
    crate::output::say(format!("host {name}: {said}"));
    Ok(())
}

#[cfg(test)]
#[path = "host_setup_tests.rs"]
mod tests;
