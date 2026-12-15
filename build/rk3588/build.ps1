param(
    [Parameter(Mandatory)]
    [ValidatePattern('^[a-zA-Z0-9_][a-zA-Z0-9_.@-]*$')]
    [string]$Device,
    [ValidateSet('prepare', 'probe', 'toolchain')]
    [string]$Target = 'probe'
)
$ErrorActionPreference = 'Stop'
Push-Location -LiteralPath $PSScriptRoot
try {
    $sdk = Join-Path '.local' ('sdk-' + [guid]::NewGuid().ToString('N'))
    $headers = Join-Path $sdk 'include'
    $libs = Join-Path $sdk 'lib'
    New-Item -ItemType Directory -Path $headers,$libs -Force | Out-Null
    # Only stage the two SDK include trees and the two target runtime libraries.
    foreach ($name in 'rockchip','rga') {
        scp -q -r -o StrictHostKeyChecking=yes "${Device}:/opt/hzhy-vendor/include/$name" "$headers/"
        if ($LASTEXITCODE -ne 0) { throw "Cannot copy headers for $name" }
    }
    foreach ($name in 'librockchip_mpp.so.1','librga.so.2') {
        scp -q -o StrictHostKeyChecking=yes "${Device}:/usr/local/ans/lib/$name" "$libs/"
        if ($LASTEXITCODE -ne 0) { throw "Cannot copy $name" }
        Get-FileHash -LiteralPath (Join-Path $libs $name) -Algorithm SHA256
    }
    Write-Host "Local SDK directory $sdk"
    if ($Target -eq 'prepare') { return }
    $options = @('--platform','linux/arm64','--build-context',"rksdk=$sdk",'--target',$Target)
    if ($Target -eq 'probe') {
        $options += @('--output','type=local,dest=.local/out')
    } else {
        $options += @('--load','--tag','mini-remote-toolchain:bookworm-arm64')
    }
    docker buildx build @options .
    if ($LASTEXITCODE -ne 0) { throw "Docker build failed for $Target" }
} finally {
    Pop-Location
}
