#!/bin/bash
# Inside the offline builder. The generated Tauri files stay in a temporary
# source tree while Cargo's target directory can be reused across builds.
set -euo pipefail
[[ $1 = "$DEB_ARCH" ]]
target=$2
triple=${target/-unknown/}
export PATH=/rust/bin:$PATH CARGO_TARGET_DIR=/work/target
export CXX="$triple-g++" RK_HEADERS=/sdk/include RK_LIBS=/sdk/lib
export OUT=/tmp/stage HOST_LIB="$CARGO_TARGET_DIR/$target/release/libmini_host.a"
export TAURI_BIN="$CARGO_TARGET_DIR/$target/release/mini-remote"
export SQLITE_LIB="/usr/lib/$triple/libsqlite3.so" DEB_LIBC=2.35
suffix=${target//-/_}
export "CARGO_TARGET_${suffix^^}_LINKER=$triple-gcc"
export "PKG_CONFIG_SYSROOT_DIR_$suffix=/sysroot"
export "PKG_CONFIG_LIBDIR_$suffix=/sysroot/usr/lib/$triple/pkgconfig:/sysroot/usr/share/pkgconfig"
export "CARGO_TARGET_${suffix^^}_RUSTFLAGS=-C link-arg=-L/sysroot/usr/lib/$triple -C link-arg=-Wl,-rpath-link,/sysroot/usr/lib/$triple -C link-arg=-Wl,-rpath-link,/sysroot/lib/$triple"
mkdir -p /tmp/src/{dist,.cache}
cd /tmp/src
cp -R --preserve=timestamps /source/{Cargo.toml,Cargo.lock,core,host,client,cli,controller,relay,skills,native} .
ln -s /source/build build
ln -s /source/.cache/libdatachannel-v0.25.0-windows-x64 .cache/
ln -s /source/dist/mini-remote-help.html dist/
cargo build --locked --release --target "$target" -p mini-host -p mrctl --lib
cargo build --locked --release --target "$target" -p mini-remote
sh build/package.sh
for bin in mini-host mini-remote; do
    "$triple-readelf" -d "$OUT/stage/usr/lib/mini-remote/$bin" > "/tmp/$bin.dynamic"
    ! grep -Eq 'librockchip|librga|/sysroot|/work/' "/tmp/$bin.dynamic" || exit 1
done
grep -F '[libwebkit2gtk-4.1.so.0]' /tmp/mini-remote.dynamic
if [[ $DEB_ARCH = arm64 ]]; then
    "$triple-readelf" -d "$OUT/stage/usr/lib/mini-remote/mini-capture" > /tmp/capture.dynamic
    grep -F '[librockchip_mpp.so.1]' /tmp/capture.dynamic
    grep -F '[librga.so.2]' /tmp/capture.dynamic
fi
cmp dist/mini-remote-help.html "$OUT/stage/usr/share/doc/mini-remote/help.html"
cp "$OUT"/*.deb /dist/
