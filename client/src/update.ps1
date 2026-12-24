# Embedded in the Windows executable. Only the native backend supplies these values.
$ErrorActionPreference = 'Stop'
# Log only fixed stage names, numeric codes and validated versions. Never
# serialize exceptions, user paths, SID, command lines or handshake tokens.
$script:phase = 'preflight'
$manual = $env:MINI_PID -eq '0'
function Write-UpgradeLog([string]$event, [string]$reason, $code = $null) {
    try {
        $dir = [IO.Path]::Combine($env:LOCALAPPDATA, 'mini-remote', 'logs')
        [void][IO.Directory]::CreateDirectory($dir)
        $file = [IO.Path]::Combine($dir, 'upgrade.jsonl')
        $info = [IO.FileInfo]::new($file)
        if ($info.Exists) {
            if ($info.Attributes -band [IO.FileAttributes]::ReparsePoint) { return }
            if ($info.Length -ge 4000000) {
                $prior = [IO.Path]::ChangeExtension($file, 'prev')
                if ([IO.File]::Exists($prior)) {
                    if ([IO.File]::GetAttributes($prior) -band [IO.FileAttributes]::ReparsePoint) { return }
                    # Windows PowerShell converts $null to an empty backup path.
                    [IO.File]::Replace($file, $prior, [NullString]::Value)
                } else { [IO.File]::Move($file, $prior) }
            }
        }
        $row = @{
            ts_ms = [DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds()
            pid = $PID
            role = 'upgrade'
            event = $event
            fields = @{phase=$script:phase;reason=$reason;code=$code;manual=$manual}
        }
        if ($env:MINI_VERSION -match '^[0-9]{1,10}\.[0-9]{1,10}\.[0-9]{1,10}$') { $row.fields.version = $env:MINI_VERSION }
        if ($env:MINI_KIND -in 'setup','zip') { $row.fields.package = $env:MINI_KIND }
        $line = ConvertTo-Json -InputObject $row -Depth 3 -Compress
        [IO.File]::AppendAllText($file, $line + [Environment]::NewLine, [Text.UTF8Encoding]::new($false))
    } catch { } # A full or unavailable log directory must not interrupt recovery.
}
function Enter-UpgradePhase([string]$name) {
    $script:phase = $name
    Write-UpgradeLog 'upgrade_phase' 'started'
}
function Stop-Upgrade([string]$reason, [string]$reply = '', $code = $null) {
    Write-UpgradeLog 'upgrade_failed' $reason $code
    if ($reply) { [Console]::WriteLine($reply) }
    exit 1
}
trap {
    Write-UpgradeLog 'upgrade_failed' 'unexpected_error' $_.Exception.HResult
    exit 1
}
Enter-UpgradePhase 'preflight'
if (!$manual) { $parent = [Diagnostics.Process]::GetProcessById([int]$env:MINI_PID) }
$stage = [IO.DirectoryInfo]::new($env:MINI_STAGE)
$root = $stage.Parent.FullName
$exe = [IO.Path]::Combine($root, 'mini-remote.exe')
$version = $env:MINI_VERSION
$installed = $env:MINI_KIND -eq 'setup'
$key = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\mini-remote'
if ($stage.Name -notmatch '^\.mini-update-[a-zA-Z0-9]+$' -or
    (!$manual -and $parent.MainModule.FileName -ne $exe) -or
    ($stage.Attributes -band [IO.FileAttributes]::ReparsePoint) -or
    $env:MINI_KIND -notin 'setup','zip' -or $version -notmatch '^\d+\.\d+\.\d+$') { Stop-Upgrade 'invalid_context' }

function Test-RegisteredCopy {
    $location = (Get-ItemProperty -LiteralPath $key -Name InstallLocation -ErrorAction SilentlyContinue).InstallLocation
    return ($location -and [IO.Path]::Combine($location, 'mini-remote.exe') -eq $exe)
}

function Get-StreamDigest($stream) {
    $sha = [Security.Cryptography.SHA256]::Create()
    try { return [BitConverter]::ToString($sha.ComputeHash($stream)).Replace('-', '') }
    finally { $sha.Dispose() }
}

function Get-FileDigest($path) {
    $stream = [IO.File]::OpenRead($path)
    try { return Get-StreamDigest $stream }
    finally { $stream.Dispose() }
}

# Rust checks ZIP and inventory names. Recheck containment and existing
# junctions at the point of use, including parents of retired files.
function Get-UpdatePath($base, $relative) {
    $path = $base
    foreach ($part in $relative.Split('/')) {
        if (!$part -or $part -in '.', '..' -or $part.Contains('\') -or $part.Contains(':')) { throw 'Invalid path' }
        $path = [IO.Path]::GetFullPath([IO.Path]::Combine($path, $part))
        if ($path -eq $stage.FullName) { throw 'Invalid destination' }
        if ([IO.File]::Exists($path) -or [IO.Directory]::Exists($path)) {
            if ([IO.File]::GetAttributes($path) -band [IO.FileAttributes]::ReparsePoint) { throw 'Unsafe link' }
        }
    }
    return $path
}

$payload = [IO.Path]::Combine($stage.FullName, 'payload')
$changed = [Collections.Stack]::new()
$created = [Collections.Stack]::new()
function New-UpdateParent($target) {
    $dir = [IO.DirectoryInfo]::new([IO.Path]::GetDirectoryName($target))
    if (!$dir.Exists) {
        New-UpdateParent $dir.FullName
        $dir.Create()
        $created.Push($dir.FullName)
    }
}

function Install-PortableFiles {
    foreach ($entry in $plan.install) {
        $source = Get-UpdatePath $payload $entry.path
        $target = Get-UpdatePath $root $entry.path
        if ((Get-FileDigest $source) -ne $entry.hash) { throw 'Staged file changed' }
        $backup = [IO.Path]::Combine($stage.FullName, [guid]::NewGuid().ToString('N'))
        if ([IO.File]::Exists($target)) {
            if ($entry.new) {
                if ((Get-FileDigest $target) -eq $entry.hash) { continue }
                throw 'An unmanaged file already exists'
            }
            [IO.File]::Replace($source, $target, $backup)
        } else {
            New-UpdateParent $target
            [IO.File]::Move($source, $target)
        }
        $changed.Push(@($target, $backup))
    }
    foreach ($entry in $plan.retire) {
        $target = Get-UpdatePath $root $entry.path
        if (![IO.File]::Exists($target) -or (Get-FileDigest $target) -ne $entry.hash) { continue }
        $backup = [IO.Path]::Combine($stage.FullName, [guid]::NewGuid().ToString('N'))
        [IO.File]::Move($target, $backup)
        $changed.Push(@($target, $backup))
    }
}

function Restore-PortableFiles {
    foreach ($pair in $changed) {
        $target, $backup = $pair
        if (![IO.File]::Exists($backup)) {
            [IO.File]::Delete($target)
        } elseif ([IO.File]::Exists($target)) {
            [IO.File]::Replace($backup, $target, $backup + '.failed')
        } else {
            [IO.File]::Move($backup, $target)
        }
    }
    foreach ($dir in $created) {
        # Never remove a directory that has acquired unrelated files.
        if (![IO.Directory]::GetFileSystemEntries($dir).Length) { [IO.Directory]::Delete($dir) }
    }
}

if ((Test-RegisteredCopy) -ne $installed) { Stop-Upgrade 'registration_changed' }
Enter-UpgradePhase 'verify_package'
if ($installed) {
    $setup = Get-UpdatePath $stage.FullName 'mini-remote-update.exe'
    # Keep the verified executable read-locked until NSIS has finished.
    $locked = [IO.File]::Open($setup, 'Open', 'Read', 'Read')
    if ((Get-StreamDigest $locked) -ne $env:MINI_DIGEST -or
        [Diagnostics.FileVersionInfo]::GetVersionInfo($setup).ProductVersion -ne $version) { Stop-Upgrade 'setup_verification' }
} else {
    $planFile = Get-UpdatePath $stage.FullName 'plan.json'
    $bytes = [IO.File]::ReadAllBytes($planFile)
    if ((Get-StreamDigest ([IO.MemoryStream]::new($bytes))) -ne $env:MINI_DIGEST) { Stop-Upgrade 'plan_digest' }
    $plan = [Text.Encoding]::UTF8.GetString($bytes) | ConvertFrom-Json
    if ([IO.File]::GetAttributes($payload) -band [IO.FileAttributes]::ReparsePoint) { Stop-Upgrade 'unsafe_payload' }
    foreach ($entry in $plan.install) {
        $source = Get-UpdatePath $payload $entry.path
        $target = Get-UpdatePath $root $entry.path
        if ([IO.Directory]::Exists($target) -or (Get-FileDigest $source) -ne $entry.hash) { Stop-Upgrade 'payload_verification' }
        if ($entry.new -and [IO.File]::Exists($target) -and (Get-FileDigest $target) -ne $entry.hash) {
            Stop-Upgrade 'file_conflict' 'CONFLICT'
        }
    }
    foreach ($entry in $plan.retire) { $null = Get-UpdatePath $root $entry.path }
}

function Start-LocalProcess($file, $arguments, $dir) {
    return [Diagnostics.Process]::Start([Diagnostics.ProcessStartInfo]@{
        FileName = $file
        WorkingDirectory = $dir
        Arguments = $arguments
        UseShellExecute = $false
        CreateNoWindow = $true
    })
}

function Get-ServiceExitReason {
    switch ($broker.ExitCode) {
        4  { 'invalid_payload' }
        6  { 'preflight_failed' }
        8  { 'restore_failed' }
        9  { 'uac_account_mismatch' }
        20 { 'stop_failed' }
        21 { 'file_replace_failed' }
        22 { 'service_config_failed' }
        23 { 'broker_start_failed' }
        24 { 'console_agent_timeout' }
        25 { 'access_start_failed' }
        26 { 'listener_timeout' }
        27 { 'commit_cancelled' }
        28 { 'listener_lost' }
        30 { 'upgrade_busy' }
        31 { 'service_unavailable' }
        32 { 'service_path_mismatch' }
        33 { 'service_digest_mismatch' }
        34 { 'service_stopped' }
        35 { 'listener_missing' }
        36 { 'service_stage_failed' }
        37 { 'service_owner_mismatch' }
        38 { 'service_version_unreadable' }
        39 { 'service_newer' }
        default { 'service_exit' }
    }
}

function Write-ServiceResult {
    Write-UpgradeLog 'service_exit' (Get-ServiceExitReason) $broker.ExitCode
}

function Wait-ServicePhase($phase, $seconds) {
    $timer = [Diagnostics.Stopwatch]::StartNew()
    while (!$events[$phase].WaitOne(150)) {
        if ($broker.HasExited) {
            Write-ServiceResult
            throw 'Service upgrade failed'
        }
        if ($timer.Elapsed.TotalSeconds -gt $seconds) { throw 'Service timeout' }
    }
}

function Start-ServiceUpgrade {
    Enter-UpgradePhase 'service_payload'
    if ($installed) {
        $unpack = Start-LocalProcess $setup '/S /MR-STAGE' $stage.FullName
        $unpack.WaitForExit()
        if ($unpack.ExitCode) { throw 'Cannot unpack service' }
    }
    $app = Get-UpdatePath $payload 'mini-remote.exe'
    $dll = Get-UpdatePath $payload 'datachannel.dll'
    $appLock = [IO.File]::OpenRead($app)
    $dllLock = [IO.File]::OpenRead($dll)
    try {
        $hash = (Get-StreamDigest $appLock).ToLowerInvariant()
        if ([Diagnostics.FileVersionInfo]::GetVersionInfo($app).ProductVersion -ne $version) { throw 'Wrong version' }
        if (!$installed -and (($plan.install | Where-Object path -eq 'mini-remote.exe').hash -ne $hash -or
            ($plan.install | Where-Object path -eq 'datachannel.dll').hash -ne (Get-StreamDigest $dllLock))) { throw 'Payload changed' }
        $export = Start-LocalProcess $app '--export-broker' $payload
        if (!$export.WaitForExit(15000) -or $export.ExitCode) { throw 'Missing broker' }
        $program = Get-UpdatePath $payload 'MiniRemoteSession.exe'
        $guard = [IO.File]::OpenRead($program)
        $token = [guid]::NewGuid().ToString('N')
        foreach ($name in 'ready','go','live','commit','abort') {
            $events[$name] = [Threading.EventWaitHandle]::new($false, 'ManualReset', "Local\mini-remote-$token-$name")
        }
        $sid = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
        Enter-UpgradePhase 'authorization'
        $script:broker = Start-Process -FilePath $program -Verb RunAs -WindowStyle Hidden -PassThru -WorkingDirectory $payload -ArgumentList "--upgrade $oldHash $hash $token $sid"
        Enter-UpgradePhase 'service_preflight'
        Wait-ServicePhase 'ready' 30
        $script:nextHash = $hash
    } finally {
        if ($guard) { $guard.Dispose() }
        $appLock.Dispose()
        $dllLock.Dispose()
    }
}

# Only snapshot the known installer footprint. Never copy user configuration.
Enter-UpgradePhase 'backup'
$oldHash = (Get-FileDigest $exe).ToLowerInvariant()
# A busy CLI or uninstaller can be detected while the old tray is still usable.
foreach ($name in 'mrctl.exe','uninstall.exe') {
    if (!$installed -and $name -eq 'uninstall.exe') { continue }
    $path = Get-UpdatePath $root $name
    if ([IO.File]::Exists($path)) {
        try { [IO.File]::Open($path, 'Open', 'Write', 'None').Dispose() }
        catch { Stop-Upgrade 'file_busy' 'BUSY' }
    }
}
$backupFiles = @{}
if ($installed) {
    $display = (Get-ItemProperty -LiteralPath $key).DisplayVersion
    $files = @('mini-remote.exe','mrctl.exe','datachannel.dll','uninstall.exe')
    foreach ($name in 'libdatachannel','opus','libjuice','libsrtp','OpenSSL','usrsctp','mini-remote-files') {
        $files += "licenses/$name.txt"
    }
    foreach ($file in $files) {
        $target = Get-UpdatePath $root $file
        if ([IO.File]::Exists($target)) {
            $copy = [IO.Path]::Combine($stage.FullName, [guid]::NewGuid().ToString('N'))
            [IO.File]::Copy($target, $copy)
            $backupFiles[$target] = $copy
        }
    }
}
$script:broker = $null
$events = @{}
$serviceKey = 'HKLM:\SYSTEM\CurrentControlSet\Services\MiniRemoteSession'
if (Test-Path -LiteralPath $serviceKey) {
    try { Start-ServiceUpgrade }
    catch {
        if ($events.abort) { [void]$events.abort.Set() }
        # The wrapper exception for a broker exit has the same HRESULT for
        # every refusal. Keep the broker's actual exit code in both log rows.
        $code = $_.Exception.HResult
        $reason = 'service_prepare_failed'
        if ($script:phase -eq 'service_payload') {
            $reason = 'service_payload_failed'
        } elseif ($script:phase -eq 'authorization') {
            $reason = 'authorization_failed'
            if ($_.Exception.GetBaseException().NativeErrorCode -eq 1223) {
                $reason = 'uac_cancelled'
                $code = 1223
            }
        } elseif ($_.Exception.Message -eq 'Service upgrade failed') {
            $reason = Get-ServiceExitReason
            $code = $broker.ExitCode
        } elseif ($_.Exception.Message -eq 'Service timeout') {
            $reason = 'service_timeout'
        }
        Stop-Upgrade $reason "DENIED $reason" $code
    }
}
Enter-UpgradePhase 'await_commit'
[Console]::WriteLine('READY')
$begun = $false
$launched = $null
try {
    if ([Console]::ReadLine() -cne 'INSTALL') {
        Write-UpgradeLog 'upgrade_cancelled' 'no_commit'
        exit 1
    }
    Enter-UpgradePhase 'wait_old_exit'
    if ($manual) {
        for ($i=0; $i -lt 360; $i++) {
            $running = Get-Process -Name mini-remote -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $exe }
            if (!$running) { break }
            Start-Sleep -Milliseconds 250
        }
        if ($running) { Stop-Upgrade 'old_process_timeout' }
    } elseif (!$parent.WaitForExit(30000)) { Stop-Upgrade 'old_process_timeout' }
    Enter-UpgradePhase 'recheck'
    if ((Test-RegisteredCopy) -ne $installed -or (Get-FileDigest $exe) -ne $oldHash) { throw 'Installation changed' }
    if ($broker -and $broker.HasExited) { throw 'Service helper exited' }
    Enter-UpgradePhase 'replace_files'
    $begun = $true
    if ($installed) {
        $process = Start-LocalProcess $setup '/S' $stage.FullName
        $process.WaitForExit()
        $locked.Dispose()
        Write-UpgradeLog 'setup_exit' 'completed' $process.ExitCode
        if ($process.ExitCode -ne 0 -or !(Test-RegisteredCopy) -or
            (Get-ItemProperty -LiteralPath $key).DisplayVersion -ne $version) { throw 'Setup failed' }
    } else {
        Install-PortableFiles
    }
    Enter-UpgradePhase 'verify_install'
    if ([Diagnostics.FileVersionInfo]::GetVersionInfo($exe).ProductVersion -ne $version) { throw 'Version mismatch' }
    if ($broker) {
        if ((Get-FileDigest $exe) -ne $nextHash) { throw 'Service mismatch' }
        Enter-UpgradePhase 'service_replace'
        [void]$events.go.Set()
        Wait-ServicePhase 'live' 130
        Write-UpgradeLog 'service_ready' 'agent_and_listener'
    }
    Enter-UpgradePhase 'desktop_start'
    $ticket = [guid]::NewGuid().ToString('N')
    $started = [Threading.EventWaitHandle]::new($false, 'ManualReset', "Local\mini-remote-$ticket-desktop")
    $launched = Start-LocalProcess $exe "--upgrade-check $ticket" $root
    Enter-UpgradePhase 'desktop_check'
    for ($i=0; !$started.WaitOne(200); $i++) {
        if ($launched.HasExited) { throw 'New desktop exited' }
        if ($i -ge 149) { throw 'Desktop timeout' }
    }
    if ($launched.WaitForExit(500)) { throw 'New desktop exited' }
    if ($broker) {
        Enter-UpgradePhase 'service_commit'
        [void]$events.commit.Set()
        if (!$broker.WaitForExit(90000) -or $broker.ExitCode) { throw 'Service did not commit' }
    }
    Write-UpgradeLog 'upgrade_success' 'confirmed'
} catch {
    $reason = switch ($_.Exception.Message) {
        'New desktop exited' { 'desktop_exit' }
        'Desktop timeout' { 'desktop_timeout' }
        'Service timeout' { 'service_timeout' }
        'Service upgrade failed' { 'service_exit' }
        'Service helper exited' { 'service_exit' }
        'Service did not commit' { 'commit_failed' }
        'Service mismatch' { 'service_mismatch' }
        'Installation changed' { 'installation_changed' }
        'Version mismatch' { 'version_mismatch' }
        'Setup failed' { 'setup_failed' }
        default { 'operation_failed' }
    }
    Write-UpgradeLog 'upgrade_failed' $reason $_.Exception.HResult
    $detail = switch ($reason) {
        'desktop_timeout' { '等待新版桌面就绪超时' }
        'desktop_exit' { '新版程序提前退出' }
        default { "升级失败（$script:phase）" }
    }
    $message = "$detail，已尝试恢复原版本。请检查远控服务。备份目录为 " + $stage.FullName
    Enter-UpgradePhase 'rollback'
    try {
        $serviceRestored = $true
        if ($broker) {
            [void]$events.abort.Set()
            $serviceRestored = $broker.WaitForExit(120000) -and $broker.ExitCode -ne 8
            if ($broker.HasExited) { Write-ServiceResult }
        }
        if ($launched -and !$launched.HasExited) {
            $launched.Kill()
            $launched.WaitForExit()
            # The UI worker also holds the EXE until its stdin reaches EOF.
            for ($i=0; $i -lt 50; $i++) {
                if (!(Get-Process -Name mini-remote -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $exe })) { break }
                Start-Sleep -Milliseconds 100
            }
        }
        if ($begun -and $installed) {
            foreach ($target in $backupFiles.Keys) {
                $copy = $backupFiles[$target]
                if (![IO.File]::Exists($target) -or (Get-FileDigest $target) -ne (Get-FileDigest $copy)) {
                    [IO.File]::Copy($copy, $target, $true)
                }
            }
            Set-ItemProperty -LiteralPath $key -Name DisplayVersion -Value $display
        } elseif ($begun) { Restore-PortableFiles }
        if ((Get-FileDigest $exe) -ne $oldHash) { throw 'Old program mismatch' }
        $null = Start-LocalProcess $exe '--tray' $root
        if (!$serviceRestored) { throw 'Service rollback failed' }
        Write-UpgradeLog 'upgrade_restored' 'old_program_launched'
    } catch {
        Write-UpgradeLog 'upgrade_recovery_failed' 'restore_failed' $_.Exception.HResult
        $message = "$detail，未能完整恢复，请检查程序和远控服务。备份目录为 " + $stage.FullName
    }
    $message += [Environment]::NewLine + '升级日志位于 %LOCALAPPDATA%\mini-remote\logs\upgrade.jsonl'
    Add-Type -AssemblyName System.Windows.Forms
    [void][Windows.Forms.MessageBox]::Show($message, 'mini-remote')
    exit 1
} finally {
    if ($broker -and !$broker.HasExited) { [void]$events.abort.Set() }
}
Enter-UpgradePhase 'cleanup'
$stage.Refresh()
if ($stage.Parent.FullName -eq $root -and $stage.Name -match '^\.mini-update-[a-zA-Z0-9]+$' -and
    !($stage.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
    try { [IO.Directory]::Delete($stage.FullName, $true) }
    catch { Write-UpgradeLog 'cleanup_failed' 'stage_in_use' $_.Exception.HResult }
}
