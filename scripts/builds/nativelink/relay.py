"""Relays TCP connections from one address to another, port for port.

Usage: relay.py LISTEN_ADDRESS TARGET_ADDRESS PORT...

Each connection to LISTEN_ADDRESS:PORT gets its own connection to
TARGET_ADDRESS:PORT, and the relay copies bytes both ways until either side
closes. The NativeLink service runs one on each Mac (install.sh):

- On this Mac it listens on the cable address for m1 and relays to the
  server on 127.0.0.1. The cable address exists only while the link is up, so
  the relay exits when it cannot bind the address or the address goes away,
  and launchd starts it again; the server itself never depends on the cable.
- On m1 it listens on 127.0.0.1 and relays over the cable. In a LaunchAgent,
  macOS's local network privacy refuses connections to the cable from
  NativeLink's binary (it is not Apple's, and macOS finds no app to ask the
  person about) but not from Apple's Python started by run.sh, so m1's
  worker and clients reach the server through this relay.
"""

import asyncio
import resource
import socket
import sys

BUFFER_BYTES = 1 << 20
# How often the relay checks that its listen address is still assigned.
ADDRESS_CHECK_SECONDS = 5
# The open files the relay asks for: each connection it carries takes two,
# and launchd starts a job with a soft limit of 256, which the Bazel clients
# and workers of one Mac pass. Each Bazel client opens at most 16
# connections (--remote_max_connections), so a relay that nears the limit
# leaks connections, and fails early.
OPEN_FILES = 4096
# The connections at which the relay logs that it carries more than the
# clients should open.
WARN_CONNECTIONS = 1024
open_connections = 0


def log(message):
    print(f"relay.py: {message}", file=sys.stderr, flush=True)


def raise_open_file_limit():
    soft, hard = resource.getrlimit(resource.RLIMIT_NOFILE)
    want = OPEN_FILES if hard == resource.RLIM_INFINITY else min(OPEN_FILES, hard)
    if soft < want:
        resource.setrlimit(resource.RLIMIT_NOFILE, (want, hard))


def address_assigned(address):
    probe = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    try:
        probe.bind((address, 0))
        return True
    except OSError:
        return False
    finally:
        probe.close()


async def pump(reader, writer, other_writer):
    """Copies reader to writer; on an error, drops both connections."""
    try:
        while data := await reader.read(BUFFER_BYTES):
            writer.write(data)
            await writer.drain()
        if writer.can_write_eof():
            writer.write_eof()
    except OSError:
        writer.transport.abort()
        other_writer.transport.abort()


async def relay(client_reader, client_writer, target, port):
    global open_connections
    open_connections += 1
    if open_connections == WARN_CONNECTIONS + 1:
        log(f"carries more than {WARN_CONNECTIONS} connections at once")
    try:
        await carry(client_reader, client_writer, target, port)
    finally:
        open_connections -= 1


async def carry(client_reader, client_writer, target, port):
    try:
        target_reader, target_writer = await asyncio.wait_for(
            asyncio.open_connection(target, port), timeout=10
        )
    except (OSError, asyncio.TimeoutError) as error:
        log(f"cannot reach {target}:{port}: {error}")
        client_writer.transport.abort()
        return
    await asyncio.gather(
        pump(client_reader, target_writer, client_writer),
        pump(target_reader, client_writer, target_writer),
    )
    client_writer.close()
    target_writer.close()


async def main(listen, target, ports):
    servers = []
    for port in ports:

        async def handle(reader, writer, port=port):
            await relay(reader, writer, target, port)

        servers.append(await asyncio.start_server(handle, listen, port))
    log(f"relaying {listen} to {target}, ports {' '.join(map(str, ports))}")
    while address_assigned(listen):
        await asyncio.sleep(ADDRESS_CHECK_SECONDS)
    log(f"{listen} is no longer assigned")
    for server in servers:
        server.close()
    sys.exit(1)


if __name__ == "__main__":
    if len(sys.argv) < 4:
        sys.exit(__doc__)
    listen_address, target_address = sys.argv[1], sys.argv[2]
    raise_open_file_limit()
    try:
        asyncio.run(main(listen_address, target_address, [int(p) for p in sys.argv[3:]]))
    except OSError as error:
        log(f"cannot listen on {listen_address}: {error}")
        sys.exit(1)
