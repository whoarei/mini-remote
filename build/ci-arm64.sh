#!/bin/bash
# Run on Linux x64 with Rust, Docker and the aarch64-unknown-linux-gnu target.
set -euo pipefail
cd "$(dirname "$0")/.."
mkdir -p .cache/ci dist
g++ -std=c++20 -Wall -Wextra build/test-capture-sync.cpp -o .cache/ci/test-capture-sync
.cache/ci/test-capture-sync
g++ -std=c++20 -Wall -Wextra build/test-rk-headless.cpp -o .cache/ci/test-rk-headless
.cache/ci/test-rk-headless
bash build/linux/prepare.sh
curl -fsSL --retry 3 https://codeload.github.com/rockchip-linux/mpp/tar.gz/c08762ebfadeb4e986d2fed993bc7a54862d3ebe -o .cache/ci/mpp.tar.gz
curl -fsSL --retry 3 https://codeload.github.com/airockchip/librga/tar.gz/2b32edcb97b601b25683e2941d888c8515da6d55 -o .cache/ci/rga.tar.gz
docker build --target ci -t mini-remote-cross:ci -f build/Dockerfile .
bash build/linux/build.sh arm64
