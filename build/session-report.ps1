[CmdletBinding()]
param(
 [string]$ClientLog = (Join-Path $env:LOCALAPPDATA 'mini-remote/logs/client.jsonl'),
 [string]$HostLog,
 [ValidatePattern('^[0-9a-f]{16}$')][string]$Session
)
$ErrorActionPreference='Stop'
# Only report numeric counters and event types, never raw signalling or input.
function Read-MiniEvents([string]$Path) {
    foreach ($line in [IO.File]::ReadLines((Resolve-Path -LiteralPath $Path).Path)) {
        try { ConvertFrom-Json -InputObject $line -ErrorAction Stop }
        catch { Write-Warning 'Skipped a malformed or partial log record' }
    }
}
function Get-MiniPercentile([object[]]$Values,[double]$P) {
    if ($Values.Count) {
        $ordered = @($Values | Sort-Object { [double]$_ })
        return $ordered[[int][Math]::Ceiling($P * $ordered.Count)-1]
    }
}
$events=@(Read-MiniEvents $ClientLog)
if (!$Session) { $Session=($events | Where-Object session | Select-Object -Last 1).session }
if (!$Session) {throw 'No completed connection in the client log'}
if ($HostLog) { $events+=@(Read-MiniEvents $HostLog) }
$events=@($events | Where-Object session -eq $Session)
if (!$events.Count) {throw 'Session not found'}
$samples=@($events | Where-Object event -eq render_stats | ForEach-Object fields)
$hostStats=@($events | Where-Object event -eq video_stats | ForEach-Object fields)
[pscustomobject]@{
 Session=$Session
 ClientSamples=$samples.Count
 HostSamples=$hostStats.Count
 ClientExit=($events | Where-Object role -eq 'client' | Select-Object -Last 1).event
 HostExit=($events | Where-Object role -eq 'host' | Select-Object -Last 1).event
 RttP50ms=Get-MiniPercentile @($samples.rtt_ms) 0.5
 RttP95ms=Get-MiniPercentile @($samples.rtt_ms) 0.95
 DecoderDXGI=($samples.Count -gt 0 -and !($samples | Where-Object { !$_.dxgi }))
 FirstFrameMs=@($events | Where-Object event -eq first_frame | ForEach-Object { $_.fields.elapsed_ms })
 RenderFpsMean=($samples.fps | Measure-Object -Average).Average
 EncodedKbpsMean=($hostStats.kbps | Measure-Object -Average).Average
 ClientDiscards=($samples.discarded | Measure-Object -Sum).Sum
 Failures=@($events | Where-Object event -eq failure).Count
} | ConvertTo-Json
