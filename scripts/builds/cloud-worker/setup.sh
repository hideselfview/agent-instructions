#!/bin/bash
# Makes this Linux host a NativeLink worker: a cloud box, or a Mac's Linux
# container. Runs as root, and every run makes the same end state.
#
# The files beside it:
#   nativelink          NativeLink's Linux binary
#   nativelink.sha256   its sha256, as `sha256sum --check` reads it
#   builds              builds' Linux binary
#   action-entry.sh     the worker's entrypoint (nativelink/action-entry.sh)
#   spot-notice.sh      the box's watch for AWS's spot notice
#   worker.json5        NativeLink's config of the worker
#
# It installs them under /var/lib/builds/opt. On a box, which runs systemd, it
# then writes and (re)starts the services. A container has no systemd: its
# entrypoint runs the worker.
set -euo pipefail
HERE=$(cd "$(dirname "$0")" && pwd -P)
ROOT=/var/lib/builds
# One run at a time: a box's boot script and `builds cloud-worker setup` both
# run this, and setup holds the same lock while it replaces the files.
exec 9>/run/builds-setup.lock
flock 9
OPT=$ROOT/opt

# One uid and gid on every instance and image, since a box's cache volume keeps
# its files' owner from one instance to the next.
getent group builds >/dev/null || groupadd --system --gid 900 builds
id builds >/dev/null 2>&1 ||
  useradd --system --uid 900 --gid builds --home-dir "$ROOT" --no-create-home --shell /usr/sbin/nologin builds
install -d -o builds -g builds "$ROOT" "$ROOT/logs" "$ROOT/worker"
# What actions on this worker run or load from the host: pkg-config, which a
# build script such as alsa-sys's runs over its sysroot's files, unzip for
# Android's library archives, and ALSA's runtime library, which a test that
# links ALSA loads when it starts.
PACKAGES=(pkg-config unzip libasound2t64)
for package in "${PACKAGES[@]}"; do
  if [ "$(dpkg-query --show --showformat='${Status}' "$package" 2>/dev/null)" != "install ok installed" ]; then
    DEBIAN_FRONTEND=noninteractive apt-get update -qq
    DEBIAN_FRONTEND=noninteractive apt-get install -y -qq --no-install-recommends "${PACKAGES[@]}"
    break
  fi
done
install -d "$OPT" "$OPT/bin" "$OPT/conf"

(cd "$HERE" && sha256sum --check --quiet nativelink.sha256)
install -m 755 "$HERE/nativelink" "$HERE/builds" "$HERE/action-entry.sh" "$HERE/spot-notice.sh" "$OPT/bin/"
install -m 644 "$HERE/worker.json5" "$OPT/conf/worker.json5"

[ -d /run/systemd/system ] || exit 0

# KillSignal=SIGINT makes a stop drain the worker: NativeLink takes no new
# action and exits once its running ones end. KillMode=mixed signals only
# NativeLink, not the actions it runs.
cat >/etc/systemd/system/builds-worker.service <<UNIT
[Unit]
Description=builds NativeLink worker
StartLimitIntervalSec=0

[Service]
User=builds
Group=builds
# NL_SLOTS, which the box's boot script writes.
EnvironmentFile=/etc/builds-worker.env
Environment=NO_COLOR=1 RUST_LOG=warn
ExecStart=$OPT/bin/nativelink $OPT/conf/worker.json5
Restart=always
RestartSec=1
Nice=0
LimitNOFILE=65536
KillSignal=SIGINT
KillMode=mixed
TimeoutStopSec=120
UNIT

cat >/etc/systemd/system/builds-spot-notice.service <<UNIT
[Unit]
Description=builds watch for AWS's spot notice
StartLimitIntervalSec=0

[Service]
ExecStart=$OPT/bin/spot-notice.sh
Restart=always
RestartSec=5
UNIT

# The tunnel's key may only listen on the two ports it forwards (its
# permitlisten options in authorized_keys), on 127.0.0.1. sshd ends a
# connection whose Mac went away, which frees the ports for the next tunnel.
cat >/etc/ssh/sshd_config.d/10-builds-tunnel.conf <<SSHD
AllowTcpForwarding remote
GatewayPorts no
ClientAliveInterval 10
ClientAliveCountMax 3
SSHD
sshd -t
systemctl try-reload-or-restart ssh.service

systemctl daemon-reload
systemctl restart builds-spot-notice.service builds-worker.service
