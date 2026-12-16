$ErrorActionPreference='Stop'
$PSNativeCommandUseErrorActionPreference=$true
Push-Location (Join-Path $PSScriptRoot '..')
try {
  cargo fmt --all --check
  cargo test --locked -p mrctl
  cargo clippy --locked -p mrctl --all-targets -- -D warnings
  cargo clippy --locked -p mrctl --target aarch64-unknown-linux-gnu -- -D warnings
  cargo test --locked -p mini-core -j 2
  # A fresh target/debug directory has no datachannel.dll yet.
  $originalPath = $env:PATH
  try {
    $rtcBin = (Resolve-Path '.cache/libdatachannel-v0.25.0-windows-x64/bin').Path
    $env:PATH = "$rtcBin;$originalPath"
    cargo test --locked -p mini-remote -j 2
  } finally {
    $env:PATH = $originalPath
  }
  cargo clippy --locked -p mini-core --all-targets -j 2 -- -D warnings
  cargo clippy --locked -p mini-host --target aarch64-unknown-linux-gnu -j 2 -- -D warnings
  cargo clippy --locked -p mini-host -j 2 -- -D warnings
  cargo clippy --locked -p mini-remote -j 2 -- -D warnings
} finally {Pop-Location}
