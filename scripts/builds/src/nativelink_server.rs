//! Which Mac runs the NativeLink server (nativelink_service.rs): this Mac,
//! `local`, with no record, or the recorded host that `builds host
//! nativelink-server <name>` names. `builds install` and `builds host
//! setup-here` place each Mac's jobs from the record (`Place::of`).

use std::path::PathBuf;

use crate::fail;
use crate::fail::{Context, Result};
use crate::host_platform::Os;
use crate::places::Places;
use crate::tool::Tool;

/// The file that names the Mac that runs the server, beside the file of the
/// recorded hosts.
fn file(places: &Places) -> PathBuf {
    crate::host::hosts_file(places).with_file_name("nativelink-server")
}

/// The Mac that runs the server: `local`, as with no record, or a recorded
/// host.
pub fn host(places: &Places) -> Result<String> {
    let file = file(places);
    match std::fs::read_to_string(&file) {
        Ok(text) => match text.trim() {
            "" => fail!("{} names no Mac", file.display()),
            name => Ok(name.to_string()),
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            Ok(crate::host::LOCAL.to_string())
        }
        Err(error) => fail!("reading {}: {error}", file.display()),
    }
}

/// Records that the Mac named <name> runs the server; `local` removes the
/// record.
pub fn record(places: &Places, name: &str) -> Result<()> {
    let file = file(places);
    if name == crate::host::LOCAL {
        return crate::whole_file::remove_if_present(&file).map(drop);
    }
    let dir = file.parent().expect("a file has a folder");
    std::fs::create_dir_all(dir).context(|| format!("creating {}", dir.display()))?;
    crate::whole_file::write(&file, format!("{name}\n"))
}

/// `builds host nativelink-server [<name>]`: says which Mac runs the server,
/// or records that the Mac <name> runs it and installs the service on every
/// Mac, the new server's Mac first (install.rs `set_up_nativelink`).
pub fn cmd(tool: &Tool, args: &crate::args::Args) -> Result<()> {
    let places = &tool.places;
    match args.positional() {
        [] => crate::output::say(format!("{} runs the NativeLink server", host(places)?)),
        [name] => {
            let named = crate::host::named(places, name)?;
            if let Some(target) = &named.target {
                let os = crate::host::read_probe(&tool.ssh(), Some(target))
                    .map_err(fail::Fail::Message)?
                    .platform
                    .os;
                if os != Os::Mac {
                    fail!("host {name} runs {os:?}: only a Mac runs the NativeLink server");
                }
                crate::nativelink_service::host_address(&named)?;
            }
            record(places, name)?;
            crate::install::set_up_nativelink(tool, name)?;
            crate::output::say(format!(
                "{name} runs the NativeLink server, with the stores its server folder holds"
            ));
        }
        _ => fail!(
            "{}",
            crate::command::Command::Host(crate::command::host::NativelinkServer).usage_text()
        ),
    }
    Ok(())
}

#[cfg(test)]
#[path = "nativelink_server_tests.rs"]
mod tests;
