# Regenerate the single H.264 IDR used by viewers without control handoff.
# Run with PowerShell 7 and FFmpeg with drawtext and libx264. Not a build step.
$ErrorActionPreference = 'Stop'
$dest = Join-Path $PSScriptRoot '../host/src/client-upgrade.h264'
$filter = @(
    "drawtext=fontfile=msyhbd.ttc:text='mini-remote':fontsize=26:fontcolor=0x8cb6ff:x=(w-tw)/2:y=127"
    "drawtext=fontfile=msyhbd.ttc:text='控制端版本过低':fontsize=50:fontcolor=white:x=(w-tw)/2:y=194"
    "drawtext=fontfile=msyh.ttc:text='请将本机的 mini-remote 更新到 0.38.0 或更高版本后重连。':fontsize=27:fontcolor=0xe4ecff:x=(w-tw)/2:y=283"
    "drawtext=fontfile=msyh.ttc:text='关闭此窗口后，前往「设置 → 软件更新」。':fontsize=24:fontcolor=0xb4c5df:x=(w-tw)/2:y=344"
) -join ','
Push-Location (Join-Path $env:WINDIR 'Fonts')
try {
    ffmpeg -hide_banner -loglevel error -y -f lavfi -i 'color=c=0x12213b:s=960x540:r=5' `
        -vf $filter -frames:v 1 -c:v libx264 -threads 1 -profile:v baseline -pix_fmt yuv420p `
        -crf 16 -tune stillimage -bsf:v 'filter_units=remove_types=6' -f h264 $dest
    if ($LASTEXITCODE) { throw 'Failed to encode the upgrade notice' }
} finally {
    Pop-Location
}
