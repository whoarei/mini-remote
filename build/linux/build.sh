#!/bin/bash
# Build the same release binaries on any x86_64 Linux Docker builder.
# Usage: bash build/linux/build.sh amd64 | arm64
set -euo pipefail
cd "$(dirname "$0")/../.."
arch=${1:?expected amd64 or arm64}
case $arch in
    amd64) target=x86_64-unknown-linux-gnu ;;
    arm64) target=aarch64-unknown-linux-gnu ;;
    *) exit 2 ;;
esac
cache=${LINUX_BUILD_CACHE:-${XDG_CACHE_HOME:-$HOME/.cache}/mini-remote/linux}
out=${LINUX_OUT:-$PWD/dist}
builder=mini-remote-linux:$arch
mkdir -p "$cache/$arch/.cargo/registry" "$out"
test -s dist/mini-remote-help.html
test -s .cache/libdatachannel-v0.25.0-windows-x64/LICENSE
test -d "$(rustc --print target-libdir --target "$target")"
if [[ ${CARGO_NET_OFFLINE:-false} != true ]]; then
    cargo fetch --locked --target "$target" --target x86_64-unknown-linux-gnu
    docker build --build-arg "DEB_ARCH=$arch" --build-arg UBUNTU_MIRROR --build-arg UBUNTU_PORTS \
        -t "$builder" -f build/linux/Dockerfile .
fi
args=()
if [[ $arch = arm64 ]]; then
    # Link-time headers and .so stubs only. Never redistribute the board SDK.
    sdk=${RK_SDK:-$cache/arm64/sdk}
    if [[ -z ${RK_SDK:-} ]]; then
        mkdir -p "$sdk"
        docker run --rm --network none --user "$(id -u):$(id -g)" -v "$sdk:/out" \
            mini-remote-cross:ci sh -ec 'cp -r /sdk/include /sdk/lib /out/'
    fi
    test -s "$sdk/lib/librga.so.2"
    args+=(-v "$sdk:/sdk:ro")
fi
# Only the dependency registry and the toolchain are mounted. No credentials
# or host compiler libraries are needed in the offline build container.
docker run --rm --network none --user "$(id -u):$(id -g)" \
    -e CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-4}" -e HOME=/work -e CARGO_NET_OFFLINE=true \
    -v "$PWD:/source:ro" -v "$(rustc --print sysroot):/rust:ro" \
    -v "${CARGO_HOME:-$HOME/.cargo}/registry:/work/.cargo/registry:ro" \
    -v "$cache/$arch:/work" -v "$out:/dist" "${args[@]}" -w /work "$builder" \
    bash /source/build/linux/compile.sh "$arch" "$target"
