#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
sdk=${TAURI_SYSROOT:-${XDG_CACHE_HOME:-$HOME/.cache}/mini-remote/tauri-bookworm-arm64}
if [[ ! -f "$sdk/.complete" ]]; then
    if [[ ${CARGO_NET_OFFLINE:-false} == true ]]; then
        echo "Missing offline Tauri sysroot: $sdk" >&2
        exit 1
    fi
    mkdir -p "$sdk"
    docker run --rm -i -v "$sdk:/sysroot" debian:bookworm-slim sh -s < build/tauri-sysroot.sh
fi
export PKG_CONFIG_SYSROOT_DIR_aarch64_unknown_linux_gnu="$sdk"
export PKG_CONFIG_LIBDIR_aarch64_unknown_linux_gnu="$sdk/usr/lib/aarch64-linux-gnu/pkgconfig:$sdk/usr/share/pkgconfig"
export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=aarch64-linux-gnu-gcc
export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_RUSTFLAGS="-C link-arg=--sysroot=$sdk -C link-arg=-Wl,-rpath-link,$sdk/usr/lib/aarch64-linux-gnu -C link-arg=-Wl,-rpath-link,$sdk/lib/aarch64-linux-gnu"
cargo build --locked --release --target aarch64-unknown-linux-gnu -p mini-remote
# Stage the executable and the link-time SQLite library together so the
# final, offline linker can use the same ARM64 ABI even with a cached SDK.
stage=.cache/tauri-arm64
mkdir -p "$stage"
install -m755 "${CARGO_TARGET_DIR:-target}/aarch64-unknown-linux-gnu/release/mini-remote" "$stage/mini-remote"
install -m644 "$sdk/usr/lib/aarch64-linux-gnu/libsqlite3.so" "$stage/libsqlite3.so"
