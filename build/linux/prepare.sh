#!/bin/bash
# Common public build inputs for both Linux release jobs.
set -euo pipefail
cd "$(dirname "$0")/../.."
mkdir -p .cache/ci dist
npm ci --prefix build/help --ignore-scripts --no-audit --no-fund
node build/help/generate.mjs
rtc=libdatachannel-v0.25.0
url=https://github.com/paullouisageneau/libdatachannel/releases/download/v0.25.0
curl -fsSL --retry 3 "$url/$rtc.zip" -o ".cache/$rtc.zip"
curl -fsSL --retry 3 "$url/$rtc-windows-x64.zip" -o ".cache/$rtc-windows-x64.zip"
echo "237bef682765b9cdc455b705618e2bae9468bb68673ce5c4b1c510dad978beff  .cache/$rtc.zip" | sha256sum -c -
# package.sh includes the license files from the Windows bundle.
echo "9b7b0bc1446af329290adccde2bc17034991b09ec23321e64115ac8fd9330e52  .cache/$rtc-windows-x64.zip" | sha256sum -c -
unzip -oq ".cache/$rtc-windows-x64.zip" -d .cache
