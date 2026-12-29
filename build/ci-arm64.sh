#!/bin/bash
# Run on Linux x64 with Rust, Docker and the aarch64-unknown-linux-gnu target.
set -euo pipefail
cd "$(dirname "$0")/.."
mkdir -p .cache/ci dist
g++ -std=c++20 -Wall -Wextra build/test-capture-sync.cpp -o .cache/ci/test-capture-sync
.cache/ci/test-capture-sync
g++ -std=c++20 -Wall -Wextra build/test-rk-headless.cpp -o .cache/ci/test-rk-headless
.cache/ci/test-rk-headless
npm ci --prefix build/help --ignore-scripts --no-audit --no-fund
node build/help/generate.mjs
rtc=libdatachannel-v0.25.0
url=https://github.com/paullouisageneau/libdatachannel/releases/download/v0.25.0
curl -fsSL --retry 3 "$url/$rtc.zip" -o ".cache/$rtc.zip"
curl -fsSL --retry 3 "$url/$rtc-windows-x64.zip" -o ".cache/$rtc-windows-x64.zip"
# package.sh includes the license files from the Windows bundle.
echo "9b7b0bc1446af329290adccde2bc17034991b09ec23321e64115ac8fd9330e52  .cache/$rtc-windows-x64.zip" | sha256sum -c -
unzip -oq ".cache/$rtc-windows-x64.zip" -d .cache
curl -fsSL --retry 3 https://codeload.github.com/rockchip-linux/mpp/tar.gz/c08762ebfadeb4e986d2fed993bc7a54862d3ebe -o .cache/ci/mpp.tar.gz
curl -fsSL --retry 3 https://codeload.github.com/airockchip/librga/tar.gz/2b32edcb97b601b25683e2941d888c8515da6d55 -o .cache/ci/rga.tar.gz
docker build --target ci -t mini-remote-cross:ci -f build/Dockerfile .
cargo build --locked --release --target aarch64-unknown-linux-gnu -p mini-host -p mrctl --lib
bash build/tauri-arm64.sh
docker run --rm --network none -v "$PWD:/src:ro" -v "$PWD/dist:/dist" mini-remote-cross:ci sh -ec '
  sh build/package.sh
  cmp dist/mini-remote-help.html /work/stage/usr/share/doc/mini-remote/help.html
  bin=/work/stage/usr/lib/mini-remote
  aarch64-linux-gnu-readelf -d "$bin/mini-remote" | grep -F "[libwebkit2gtk-4.1.so.0]"
  test -f "$bin/desktop_bridge.py"
  aarch64-linux-gnu-readelf -d "$bin/mini-capture" > /work/deps
  grep -F "[librga.so.2]" /work/deps
  grep -F "[librockchip_mpp.so.1]" /work/deps
  cp /work/*.deb /dist/
'
