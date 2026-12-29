param([switch]$DesktopCapture)
$ErrorActionPreference='Stop'
$PSNativeCommandUseErrorActionPreference=$true
Push-Location (Join-Path $PSScriptRoot '..')
try {
  cargo fmt --all --check
  cargo test --locked -p mini-relay
  cargo clippy --locked -p mini-relay --all-targets -- -D warnings
  cargo test --locked -p mrctl
  cargo clippy --locked -p mrctl --all-targets -- -D warnings
  cargo clippy --locked -p mrctl --target aarch64-unknown-linux-gnu -- -D warnings
  cargo test --locked -p mini-core -j 2
  # A fresh target/debug directory has no datachannel.dll yet.
  $originalPath = $env:PATH
  $originalLink = $env:_LINK_
  try {
    $rtcBin = (Resolve-Path '.cache/libdatachannel-v0.25.0-windows-x64/bin').Path
    $env:PATH = "$rtcBin;$originalPath"
    cargo test --locked -p mini-remote -j 2
    # mini-host normally gets its native dependencies from the Windows app.
    # Select this build's library even when several target profiles exist.
    $native = cargo build --locked -p mini-remote -j 2 --message-format=json-render-diagnostics |
      Select-String 'static=mininative' |
      ForEach-Object { $_.Line | ConvertFrom-Json } |
      Where-Object { $_.reason -eq 'build-script-executed' -and $_.linked_libs -contains 'static=mininative' }
    if (!$native -or @($native).Count -ne 1) { throw 'Cannot identify the current Windows native library' }
    $libs = $native.linked_libs | Where-Object { $_ -ne 'static=mininative' } |
      ForEach-Object { "$_.lib" }
    $env:_LINK_ = "$originalLink `"$($native.out_dir)\mininative.lib`" /LIBPATH:`"$rtcBin\..\lib`" $libs"
    cargo test --locked -p mini-host --lib -j 2
    if ($DesktopCapture) {
      cargo test --locked -p mini-host --lib live_desktop_capture -- --ignored --nocapture
    }
  } finally {
    $env:PATH = $originalPath
    $env:_LINK_ = $originalLink
  }
  cargo clippy --locked -p mini-core --all-targets -j 2 -- -D warnings
  cargo clippy --locked -p mini-host --target aarch64-unknown-linux-gnu -j 2 -- -D warnings
  cargo clippy --locked -p mini-host -j 2 -- -D warnings
  cargo clippy --locked -p mini-remote -j 2 -- -D warnings
} finally {Pop-Location}
