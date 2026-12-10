//! An ssh connection from a build to a host that runs one command there,
//! which says `held` and then runs until the connection ends, however it ends:
//! `keep_host_awake` (awake.rs) holds the host's power assertions that way,
//! and `host_guard` holds a checkout's build guard. The connection is the
//! lifetime of what the command holds.

use crate::fail::Result;

/// What the command on the host prints once it holds what it holds.
pub const HELD: &str = "held";

/// The host side of the connection: writes `HELD` and a newline to <out>, then
/// reads <input> until it ends, which holds whatever the caller took before
/// calling for as long as the connection lasts.
pub fn say_held_until_input_ends(
    input: &mut dyn std::io::Read,
    out: &mut dyn std::io::Write,
) -> Result<()> {
    use crate::fail::Context;

    writeln!(out, "{HELD}")
        .and_then(|()| out.flush())
        .context(|| "Builds could not say that it holds what the connection asked".into())?;
    std::io::copy(input, &mut std::io::sink())
        .context(|| "Builds could not read the connection that holds what it asked".into())?;
    Ok(())
}
