//! The NativeLink scheduler's admin endpoints, which the 1.9.4 binary serves
//! on the workers' port under `/admin/scheduler/<scheduler>/`, as JSON: its
//! workers (nativelink_workers.rs) and its queued actions
//! (nativelink_queue.rs).

use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::time::Duration;

use crate::fail;
use crate::fail::{Context, Result};

/// How long a read of an endpoint may take: the scheduler answers on this
/// Mac, or over the cable through the relay.
const LIMIT: Duration = Duration::from_secs(2);

/// The body of the scheduler's answer to <path> at <address>, asking for
/// <what> (`its workers`). Fails when it does not answer within `LIMIT`, or
/// answers with no whole body.
pub fn get(address: Ipv4Addr, port: u16, path: &str, what: &str) -> Result<String> {
    let socket = SocketAddr::from((address, port));
    let doing = || format!("asking the NativeLink scheduler at {socket} for {what}");
    let mut stream = TcpStream::connect_timeout(&socket, LIMIT).context(doing)?;
    stream.set_read_timeout(Some(LIMIT)).context(doing)?;
    stream.set_write_timeout(Some(LIMIT)).context(doing)?;
    write!(
        stream,
        "GET {path} HTTP/1.1\r\nHost: {socket}\r\nConnection: close\r\n\r\n"
    )
    .context(doing)?;
    let mut answer = Vec::new();
    stream.read_to_end(&mut answer).context(doing)?;
    body(&String::from_utf8_lossy(&answer), path)
}

/// The body of the HTTP answer <answer> to <path>, which must say 200 and
/// give its length, as the 1.9.4 binary's answers do.
fn body(answer: &str, path: &str) -> Result<String> {
    let Some((head, body)) = answer.split_once("\r\n\r\n") else {
        fail!("the NativeLink scheduler's answer to {path} has no body: {answer:?}");
    };
    let status = head.lines().next().unwrap_or("");
    if status.split_whitespace().nth(1) != Some("200") {
        fail!("the NativeLink scheduler answered {path} with {status:?}: {body}");
    }
    if head
        .to_ascii_lowercase()
        .contains("transfer-encoding: chunked")
    {
        fail!("the NativeLink scheduler sent {path} in chunks, which builds does not read");
    }
    Ok(body.to_string())
}

#[cfg(test)]
#[path = "nativelink_admin_tests.rs"]
mod tests;
