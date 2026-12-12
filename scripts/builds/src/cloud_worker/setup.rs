//! `builds cloud-worker setup`: builds builds for Linux in the caller's
//! checkout of agent-instructions, and on the server's Mac starts each box in
//! turn, copies the worker's files onto its volume, runs setup.sh there,
//! records the box's host key and ends the instance. The box's boot script
//! (cloud-worker/stack.yaml) runs setup.sh from the volume at every later
//! start. A run after a change to any of the files updates every box the same
//! way.

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use crate::args::Args;
use crate::cloud_worker::aws::{AwsCli, Cloud, Volume};
use crate::cloud_worker::box_ssh::{self, HostKey};
use crate::cloud_worker::{Files, cloud, end_instance, start_box, worker_name};
use crate::fail;
use crate::fail::{Context, Result};
use crate::host::{Host, Ssh, sh_quote};
use crate::output::note;
use crate::tool::Tool;

/// The flags of the Linux build, for the boxes' x86-64: the Macs run all of
/// it, since no box's worker may run yet. `rust_exec=macos` also makes `builds
/// bazel` add no box config (bazel.rs `route`).
const BUILD_FLAGS: [&str; 3] = [
    "--compilation_mode=opt",
    "--platforms=//bazel/platforms:linux_x86_64",
    "--//bazel/config:rust_exec=macos",
];
const TARGET: &str = "//scripts/builds:builds";

/// The folder on a box's volume that its boot script runs setup.sh from.
const SETUP_DIR: &str = "/var/lib/builds/setup";

/// The scripts setup.sh installs, and setup.sh itself.
const SCRIPTS: [(&str, &str); 3] = [
    ("setup.sh", include_str!("../../cloud-worker/setup.sh")),
    (
        "spot-notice.sh",
        include_str!("../../cloud-worker/spot-notice.sh"),
    ),
    (
        "action-entry.sh",
        include_str!("../../nativelink/action-entry.sh"),
    ),
];

/// What a box's ssh runs to tell that sshd serves the volume's host key. The
/// box's boot script (builds-boot.service, stack.yaml) mounts the volume,
/// writes the key's public half to /etc/ssh and restarts sshd; the image has
/// no host key of its own, and the sshd that runs before the script has none
/// or another. The script stops sshd before it installs the key and starts it
/// after, so an sshd that answers serves the key. It exits 0 when sshd on the
/// box's loopback address serves that key, and 1 with the reason on stderr
/// when it does not yet, as while sshd is stopped. A program that cannot run
/// (status 126 or more) ends the wait at once (`wait_for_ssh`). OpenSSH 10's
/// ssh-keyscan also prints a `# host banner` comment line to stdout, which the
/// comparison leaves out.
const BOOT_PROBE: &str = "\
mountpoint -q /var/lib/builds || { echo 'the volume is not mounted' >&2; exit 1; }; \
[ -r /etc/ssh/ssh_host_ed25519_key.pub ] || { echo 'the boot script has written no host key' >&2; exit 1; }; \
want=$(cut -d' ' -f1,2 /etc/ssh/ssh_host_ed25519_key.pub); \
err=$(mktemp); trap 'rm -f \"$err\"' EXIT; scan=$(ssh-keyscan -t ed25519 127.0.0.1 2>\"$err\"); status=$?; \
[ $status -lt 126 ] || { echo \"ssh-keyscan failed ($status): $(cat \"$err\")\" >&2; exit 2; }; \
got=$(echo \"$scan\" | grep -v '^#' | cut -d' ' -f2,3); \
[ \"$want\" = \"$got\" ] || { echo \"sshd serves no matching host key (ssh-keyscan status $status): $(cat \"$err\")\" >&2; exit 1; }";

/// How long a box may take to boot and let ssh in.
const BOOT_LIMIT: Duration = Duration::from_secs(10 * 60);

pub fn cmd(tool: &Tool, ssh: &Ssh, server: Option<&Host>, args: &Args) -> Result<()> {
    match args.value("builds")? {
        Some(builds) => {
            if let Some(host) = server {
                fail!(
                    "--builds names a file on the server's Mac, which is host {}",
                    host.name
                );
            }
            set_up_boxes(tool, Path::new(builds))
        }
        None => {
            let built = build_for_linux(&tool.program)?;
            match server {
                Some(host) => set_up_there(ssh, host, &built),
                None => set_up_boxes(tool, &built),
            }
        }
    }
}

/// Builds builds for Linux with this program's `builds bazel`, in the caller's
/// folder, and returns the program's path.
fn build_for_linux(builds: &Path) -> Result<PathBuf> {
    let bazel = |verb: &str, extra: &[&str]| {
        let mut command = Command::new(builds);
        command.args(["bazel", verb]).args(BUILD_FLAGS).args(extra);
        command
    };
    run_build(bazel(
        "build",
        &["--remote_download_outputs=toplevel", TARGET],
    ))?;
    let said = |mut command: Command| -> Result<String> {
        let output = command
            .stderr(crate::output::inherit())
            .output()
            .context(|| "running builds bazel".to_string())?;
        if !output.status.success() {
            fail!(
                "asking Bazel for the Linux program failed ({})",
                output.status
            );
        }
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
    };
    let file = said(bazel("cquery", &["--output=files", TARGET]))?;
    let root = said(bazel("info", &["execution_root"]))?;
    Ok(Path::new(&root).join(file))
}

/// Runs <build>, a `builds bazel build`, and passes its stderr through. Fails
/// with what `builds bazel` refused, when it refused to start Bazel: its last
/// message, which is the lines from the last one that starts `builds: `.
fn run_build(mut build: Command) -> Result<()> {
    let running = || "running builds bazel build".to_string();
    let mut child = build.stderr(Stdio::piped()).spawn().context(running)?;
    let stderr = child.stderr.take().expect("stderr is piped");
    let mut refusal = Vec::new();
    let mut bazel_ran = false;
    for line in BufReader::new(stderr).split(b'\n') {
        let line = line.context(running)?;
        let line = String::from_utf8_lossy(&line);
        crate::output::relayed(&line);
        bazel_ran |= line.starts_with("INFO: Invocation ID:");
        match line.strip_prefix("builds: ") {
            Some(message) => refusal = vec![message.to_string()],
            None if !refusal.is_empty() => refusal.push(line.into_owned()),
            None => {}
        }
    }
    let status = child.wait().context(running)?;
    if status.success() {
        return Ok(());
    }
    let why = if bazel_ran {
        "Bazel's errors are above".to_string()
    } else if refusal.is_empty() {
        "the lines above say why".to_string()
    } else {
        refusal.join("\n")
    };
    fail!("building builds for Linux failed ({status}): {why}");
}

/// Copies <builds> to the server's Mac and runs the setup there.
fn set_up_there(ssh: &Ssh, host: &Host, builds: &Path) -> Result<()> {
    let bytes = std::fs::read(builds).context(|| format!("reading {}", builds.display()))?;
    let there = crate::host_setup::send(
        ssh,
        host,
        "builds for Linux",
        &bytes,
        "part=$(mktemp -t builds-linux) && cat > \"$part\" && echo \"$part\"",
    )?;
    let script = format!(
        "{root}\"$HOME/.local/bin/builds\" cloud-worker setup --builds {there}; status=$?; rm -f {there}; exit $status",
        root = crate::remote::root_script(host),
        there = sh_quote(&there)
    );
    let status = crate::host::command_at(ssh, host, &script, crate::host::Terminal::None)?
        .status()
        .context(|| format!("running the setup on host {}", host.name))?;
    if !status.success() {
        fail!("the setup on host {} failed ({status})", host.name);
    }
    Ok(())
}

/// Sets up every box with <builds>, builds' program for Linux.
fn set_up_boxes(tool: &Tool, builds: &Path) -> Result<()> {
    let files = Files::of(&tool.places);
    let cloud = cloud(tool, &files)?;
    if !files.key().is_file() {
        fail!("there is no tunnel key: `builds cloud-worker key` makes it");
    }
    let volumes = cloud.volumes()?;
    if volumes.is_empty() {
        fail!("the AWS account has no box: create the stack of cloud-worker/stack.yaml first");
    }
    let staged = files
        .folder
        .join(format!("setup-files.{}", crate::text::staged_suffix()));
    std::fs::create_dir_all(&staged).context(|| format!("creating {}", staged.display()))?;
    let result = stage(&staged, builds).and_then(|()| {
        volumes.iter().try_for_each(|volume| {
            let config = staged.join("worker.json5");
            crate::whole_file::write(
                &config,
                crate::nativelink_service::cloud_worker_config(volume.number),
            )?;
            set_up_box(tool, &files, &cloud, volume, &staged)
        })
    });
    let removed =
        std::fs::remove_dir_all(&staged).context(|| format!("removing {}", staged.display()));
    crate::fail::with_cleanup(result, removed)
}

/// Writes the files that every box takes into <folder>.
fn stage(folder: &Path, builds: &Path) -> Result<()> {
    std::fs::copy(builds, folder.join("builds"))
        .context(|| format!("copying {}", builds.display()))?;
    crate::download::unpack_member(
        crate::nativelink_service::LINUX_URL,
        "nativelink",
        folder,
        "NativeLink for Linux",
    )?;
    crate::download::checked(
        &folder.join("nativelink"),
        crate::nativelink_service::LINUX_URL,
        crate::nativelink_service::LINUX_BINARY_SHA256,
    )?;
    crate::whole_file::write(
        &folder.join("nativelink.sha256"),
        format!(
            "{}  nativelink\n",
            crate::nativelink_service::LINUX_BINARY_SHA256
        ),
    )?;
    for (name, text) in SCRIPTS {
        crate::whole_file::write_executable(&folder.join(name), text)?;
    }
    Ok(())
}

/// Starts box <volume>'s instance unless it has one, sets it up from <staged>
/// and ends it, whether or not the setup succeeded.
fn set_up_box(
    tool: &Tool,
    files: &Files,
    cloud: &AwsCli,
    volume: &Volume,
    staged: &Path,
) -> Result<()> {
    let name = worker_name(volume.number);
    note(format!("setting up {name}"));
    let instance = {
        let _lock = files.lock()?;
        let live = cloud
            .instances()?
            .into_iter()
            .find(|instance| instance.number == volume.number && instance.life.is_live());
        match live {
            Some(instance) => {
                cloud.wait_running(&instance.id)?;
                // The job may not have attached the volume yet.
                if cloud
                    .volumes()?
                    .iter()
                    .any(|now| now.id == volume.id && now.available)
                {
                    cloud.attach(&volume.id, &instance.id)?;
                }
                instance.id
            }
            None => start_box(files, cloud, volume, super::sizes::Size::Usual)?.1,
        }
    };
    let Some(instance) = cloud
        .instances()?
        .into_iter()
        .find(|found| found.id == instance)
    else {
        fail!("AWS lists no instance {instance} of {name}");
    };
    let result = match &instance.ip {
        Some(ip) => install(tool, files, volume, ip, staged),
        None => Err(crate::fail::Fail::Message(format!(
            "{name} runs with no public address"
        ))),
    };
    let ended = end_instance(files, cloud, volume.number, &instance.id, &instance.kind);
    crate::fail::with_cleanup(result, ended)?;
    note(format!("set up {name}"));
    Ok(())
}

/// Copies the files of <staged> onto the volume of the box at <ip>, runs
/// setup.sh there and records the volume as set up.
fn install(tool: &Tool, files: &Files, volume: &Volume, ip: &str, staged: &Path) -> Result<()> {
    let number = volume.number;
    let name = worker_name(number);
    // A volume set up before keeps its host key. Another volume, as of a stack
    // made again, serves another key and has a new action log.
    let pinned = files.is_set_up(volume)?;
    if !pinned {
        for file in [files.set_up_volume(number), files.known_hosts(number)] {
            crate::whole_file::remove_if_present(&file)?;
        }
        let log = files.actions_log(number);
        if log.is_file() {
            let aside = log.with_extension("log.old");
            std::fs::rename(&log, &aside)
                .context(|| format!("moving {} to {}", log.display(), aside.display()))?;
        }
    }
    let ssh = |script: &str| {
        box_ssh::command(
            &tool.system,
            files,
            number,
            ip,
            HostKey::Record,
            &[],
            Some(script),
        )
    };
    // A box with no recorded key records the first one its probe sees, so an
    // attempt that sees another sshd's key must not leave it: each attempt
    // starts with no key recorded, and the one that passes records the key
    // that the boot script gave sshd.
    wait_for_ssh(&name, || {
        if !pinned {
            crate::whole_file::remove_if_present(&files.known_hosts(number))?;
        }
        ssh(BOOT_PROBE)
    })?;

    // The lock is setup.sh's, which the box's boot script may be running.
    let unpack = format!(
        "sudo flock /run/builds-setup.lock sh -c {}",
        sh_quote(&format!(
            "mountpoint -q /var/lib/builds && rm -rf {SETUP_DIR}.new && mkdir -p {SETUP_DIR}.new && tar xf - -C {SETUP_DIR}.new && rm -rf {SETUP_DIR} && mv {SETUP_DIR}.new {SETUP_DIR}"
        ))
    );
    let mut tar = Command::new("tar")
        .args(["cf", "-", "-C"])
        .arg(staged)
        .arg(".")
        // macOS's tar would pack each file's extended attributes too.
        .env("COPYFILE_DISABLE", "1")
        .stdout(Stdio::piped())
        .spawn()
        .context(|| "running tar".to_string())?;
    let copied = ssh(&unpack)?
        .stdin(tar.stdout.take().expect("tar's output is piped"))
        .status()
        .context(|| format!("copying the files to {name}"))?;
    let packed = tar.wait().context(|| "waiting for tar".to_string())?;
    if !copied.success() || !packed.success() {
        fail!("copying the files to {name} failed (tar {packed}, ssh {copied})");
    }
    let run = ssh(&format!("sudo bash {SETUP_DIR}/setup.sh"))?
        .status()
        .context(|| format!("running setup.sh on {name}"))?;
    if !run.success() {
        fail!("setup.sh on {name} failed ({run})");
    }
    crate::whole_file::write(&files.set_up_volume(number), format!("{}\n", volume.id))
}

/// Waits until <attempt>'s probe passes over ssh: a box that boots answers
/// nothing that could be waited on. ssh's own failure (status 255) and a probe
/// that finds the box not ready (status 1) are tried again until `BOOT_LIMIT`;
/// any other status ends the wait at once.
fn wait_for_ssh(name: &str, attempt: impl Fn() -> Result<Command>) -> Result<()> {
    let start = crate::clock::Moment::now();
    loop {
        let output = attempt()?
            .output()
            .context(|| format!("running ssh to {name}"))?;
        if output.status.success() {
            return Ok(());
        }
        let said = String::from_utf8_lossy(&output.stderr).trim().to_string();
        if !matches!(output.status.code(), Some(1 | 255)) {
            fail!("probing {name}'s boot failed ({}): {said}", output.status);
        }
        if start.elapsed() >= BOOT_LIMIT {
            let minutes = BOOT_LIMIT.as_secs() / 60;
            if output.status.code() == Some(255) {
                fail!("{name} let no ssh in within {minutes} minutes: {said}");
            }
            fail!("{name}'s boot had not finished within {minutes} minutes: {said}");
        }
        std::thread::sleep(Duration::from_secs(2));
    }
}

#[cfg(test)]
#[path = "setup_tests.rs"]
mod tests;
