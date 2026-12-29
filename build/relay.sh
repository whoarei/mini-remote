#!/bin/bash
# Independent Linux servers. They have no GUI, RTC or SQLite dependencies.
set -euo pipefail
cd "$(dirname "$0")/.."
version=$(python3 build/version.py)
out=${1:-dist}
mkdir -p "$out"
cargo test --locked -p mini-relay
export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=aarch64-linux-gnu-gcc
for arch in x64 arm64; do
    target=x86_64-unknown-linux-gnu
    if [[ $arch == arm64 ]]; then target=aarch64-unknown-linux-gnu; fi
    cargo build --release --locked -p mini-relay --target "$target"
    bin="${CARGO_TARGET_DIR:-target}/$target/release"
    tar -czf "$out/mini-relay_${version}_linux-$arch.tar.gz" \
        -C "$PWD/docs" relay.md -C "$PWD/relay" mini-relay.service \
        -C "$(realpath "$bin")" mini-relay
done
