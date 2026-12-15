#!/bin/sh
set -eu
export LC_ALL=C
headers=${RK_HEADERS:-/opt/hzhy-vendor/include}
libs=${RK_LIBS:-/usr/local/ans/lib}
out=${1:?Expected output path}
src=$(dirname "$0")/probe.cpp
test "$(dpkg --print-architecture)" = arm64
pkg-config --exists libdrm
# Link the exact runtime SONAMEs. The unversioned SDK symlinks may differ.
c++ -std=c++20 -Wall -Wextra -isystem "$headers/rockchip" -isystem "$headers/rga" \
  $(pkg-config --cflags libdrm) "$src" -o "$out" \
  -L"$libs" -l:librockchip_mpp.so.1 -l:librga.so.2 $(pkg-config --libs libdrm)
readelf -h "$out" | grep 'Machine:.*AArch64'
readelf -d "$out" | grep NEEDED
for name in librockchip_mpp.so.1 librga.so.2 libdrm.so.2; do
  readelf -d "$out" | grep -Fq "[$name]"
done
if [ "${LINK_ONLY:-0}" != 1 ]; then
  LD_LIBRARY_PATH="$libs" LD_BIND_NOW=1 "$out"
fi
