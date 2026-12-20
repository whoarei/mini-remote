# UI and recovery contract for both launchers. No installed instance is used.
[CmdletBinding()]
param(
    [switch]$WindowsOnly,
    [string]$Distribution,
    [string]$LinuxTargetDir
)
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
$originalNodePath = $env:NODE_PATH
Push-Location (Join-Path $PSScriptRoot '..')
try {
    if (Test-Path -LiteralPath '.cache/ci/ui/node_modules/playwright') {
        $env:NODE_PATH = "$(Resolve-Path .cache/ci/ui/node_modules);$originalNodePath"
    }
    node build/test-tabs.cjs
    node build/test-enrollment.cjs
    node build/test-conversations.cjs
    if (!$WindowsOnly) {
        $arguments = @()
        if ($Distribution) { $arguments += @('--distribution', $Distribution) }
        $arguments += @('--exec','env')
        if ($LinuxTargetDir) {
            if (!$LinuxTargetDir.StartsWith('/')) { throw 'Expected an absolute Linux target directory' }
            $arguments += "CARGO_TARGET_DIR=$LinuxTargetDir"
        }
        $arguments += @('sh','-lc','bash build/test-tauri-linux.sh && exec sh build/verify-gtk.sh')
        wsl.exe @arguments
    }
} finally {
    $env:NODE_PATH = $originalNodePath
    Pop-Location
}
