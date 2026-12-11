//! Downloading a program that builds installs from its release, such as
//! NativeLink (nativelink_service.rs) and bazel-diff (bazel_diff.rs).

use std::path::Path;
use std::process::{Command, Stdio};

use crate::fail;
use crate::fail::{Context, Result};
use crate::host::sh_quote;

/// Downloads the gzipped tar archive at <url> and puts only its file <member>
/// in <dir>, under the member's own file name.
pub fn unpack_member(url: &str, member: &str, dir: &Path, what: &str) -> Result<()> {
    let depth = member.matches('/').count();
    unpack(
        url,
        dir,
        what,
        &format!("--strip-components={depth} {}", sh_quote(member)),
    )
}

fn unpack(url: &str, dir: &Path, what: &str, tar_args: &str) -> Result<()> {
    let script = format!(
        "curl -fsSL {} | tar xzf - -C {} {tar_args}",
        sh_quote(url),
        sh_quote(&dir.to_string_lossy())
    );
    let output = Command::new("sh")
        .args(["-c", &script])
        .stdin(Stdio::null())
        .output()
        .context(|| "running curl and tar".to_string())?;
    if !output.status.success() {
        fail!(
            "downloading {what} failed ({}): {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(())
}

/// Downloads the file at <url> to <path>.
pub fn file(url: &str, path: &Path, what: &str) -> Result<()> {
    let output = Command::new("curl")
        .args(["-fsSL", "--output"])
        .arg(path)
        .arg(url)
        .stdin(Stdio::null())
        .output()
        .context(|| format!("downloading {what}"))?;
    if !output.status.success() {
        fail!(
            "downloading {what} from {url} failed ({}): {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(())
}

/// The bytes of <path>, a file that <url> gave, which fails unless their
/// sha256 is <sha256>.
pub fn checked(path: &Path, url: &str, sha256: &str) -> Result<Vec<u8>> {
    let bytes = std::fs::read(path).context(|| format!("reading {}", path.display()))?;
    let sha = {
        use sha2::Digest;
        format!("{:x}", sha2::Sha256::digest(&bytes))
    };
    if sha != sha256 {
        fail!("the file of {url} has the sha256 {sha}, not {sha256}");
    }
    Ok(bytes)
}

#[cfg(test)]
#[path = "download_tests.rs"]
mod tests;
