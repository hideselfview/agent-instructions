# shellcheck shell=bash disable=SC2034
# The NativeLink release that install.sh installs, sourced by install.sh.
# To move the pin, change all four lines: the tarball's sha256 is the release
# asset's digest on GitHub, and the binary's is `shasum -a 256` of the
# `nativelink` file the tarball contains.
NATIVELINK_VERSION=1.9.4
NATIVELINK_URL=https://github.com/TraceMachina/nativelink/releases/download/v1.9.4/nativelink-1.9.4-aarch64-apple-darwin.tar.gz
NATIVELINK_TARBALL_SHA256=95752056b068a9b8fdfdba3be4e8a741a09c9be26143c27adedc135cbf7624d4
NATIVELINK_BINARY_SHA256=c434321d057680526ba71626a6bb55858132014cea0f4560755942186069660b
