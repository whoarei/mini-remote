#!/bin/sh
# Run in a disposable Debian bookworm container. Extract ARM64 packages
# without installing foreign maintainer scripts or replacing host tools.
set -eu
dpkg --add-architecture arm64
apt-get update -qq
apt-get -o APT::Architecture=arm64 -o Dir::State::status=/dev/null \
    --no-install-recommends -y --download-only install \
    libwebkit2gtk-4.1-dev:arm64 libayatana-appindicator3-dev:arm64 libsqlite3-dev:arm64
for deb in /var/cache/apt/archives/*_arm64.deb /var/cache/apt/archives/*_all.deb; do
    dpkg-deb -x "$deb" /sysroot
done
# Debian -dev packages include absolute links into /lib. Redirect them
# within the extracted tree so the linker never chooses the static archive.
for f in /sysroot/usr/lib/aarch64-linux-gnu/*.so; do
    dest=$(readlink "$f" || :)
    case "$dest" in
        /lib/aarch64-linux-gnu/*) ln -sfn "../../..$dest" "$f";;
    esac
done
touch /sysroot/.complete
