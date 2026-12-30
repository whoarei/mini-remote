#!/bin/bash
# Ubuntu 22.04 is the oldest supported userland. Never link against a
# developer workstation's newer glibc, libstdc++ or GTK.
set -euo pipefail
arch=${1:?expected amd64 or arm64}
mirror=${UBUNTU_MIRROR:-http://archive.ubuntu.com/ubuntu}
ports=${UBUNTU_PORTS:-http://ports.ubuntu.com/ubuntu-ports}
extra=()
case "$arch" in
    amd64) triple=x86_64-linux-gnu ;;
    arm64) triple=aarch64-linux-gnu; dpkg --add-architecture arm64; extra=(g++-aarch64-linux-gnu) ;;
    *) exit 2 ;;
esac
for suite in jammy jammy-updates jammy-security; do
    echo "deb [arch=amd64] $mirror $suite main universe"
    if [[ $arch = arm64 ]]; then
        echo "deb [arch=arm64] $ports $suite main universe"
    fi
done > /etc/apt/sources.list
export DEBIAN_FRONTEND=noninteractive
apt-get -o Acquire::Retries=3 update
apt-get -o Acquire::Retries=3 install -y --no-install-recommends \
    g++ cmake ninja-build make pkg-config unzip ca-certificates git \
    "${extra[@]}" \
    libssl-dev:"$arch" libsqlite3-dev:"$arch" libdrm-dev:"$arch"
# Extract only the target SDK. Installing a foreign WebKitGTK stack would
# run target maintainer scripts on the builder and require binfmt.
apt-get -o Acquire::Retries=3 -o APT::Architecture="$arch" -o Dir::State::status=/dev/null \
    --no-install-recommends -y --download-only install \
    libwebkit2gtk-4.1-dev:"$arch" libayatana-appindicator3-dev:"$arch" libsqlite3-dev:"$arch"
mkdir /sysroot
for deb in /var/cache/apt/archives/*_{"$arch",all}.deb; do
    [[ ! -e $deb ]] || dpkg-deb -x "$deb" /sysroot
done
for file in /sysroot/usr/lib/"$triple"/*.so; do
    link=$(readlink "$file" || :)
    case $link in
        /lib/"$triple"/*) ln -sfn "../../..$link" "$file";;
    esac
done
test -e "/sysroot/usr/lib/$triple/pkgconfig/webkit2gtk-4.1.pc"
rm -rf /var/lib/apt/lists/* /var/cache/apt/archives/*.deb
