# Embedded in the Windows executable. Only the native backend supplies these values.
$ErrorActionPreference = 'Stop'
$manual = $env:MINI_PID -eq '0'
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
    $env:MINI_KIND -notin 'setup','zip' -or $version -notmatch '^\d+\.\d+\.\d+$') { exit 1 }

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

if ((Test-RegisteredCopy) -ne $installed) { exit 1 }
if ($installed) {
    $setup = Get-UpdatePath $stage.FullName 'mini-remote-update.exe'
    # Keep the verified executable read-locked until NSIS has finished.
    $locked = [IO.File]::Open($setup, 'Open', 'Read', 'Read')
    if ((Get-StreamDigest $locked) -ne $env:MINI_DIGEST -or
        [Diagnostics.FileVersionInfo]::GetVersionInfo($setup).ProductVersion -ne $version) { exit 1 }
} else {
    $planFile = Get-UpdatePath $stage.FullName 'plan.json'
    $bytes = [IO.File]::ReadAllBytes($planFile)
    if ((Get-StreamDigest ([IO.MemoryStream]::new($bytes))) -ne $env:MINI_DIGEST) { exit 1 }
    $plan = [Text.Encoding]::UTF8.GetString($bytes) | ConvertFrom-Json
    if ([IO.File]::GetAttributes($payload) -band [IO.FileAttributes]::ReparsePoint) { exit 1 }
    foreach ($entry in $plan.install) {
        $source = Get-UpdatePath $payload $entry.path
        $target = Get-UpdatePath $root $entry.path
        if ([IO.Directory]::Exists($target) -or (Get-FileDigest $source) -ne $entry.hash) { exit 1 }
        if ($entry.new -and [IO.File]::Exists($target) -and (Get-FileDigest $target) -ne $entry.hash) {
            [Console]::WriteLine('CONFLICT')
            exit 1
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

function Wait-ServicePhase($phase, $seconds) {
    $timer = [Diagnostics.Stopwatch]::StartNew()
    while (!$events[$phase].WaitOne(150)) {
        if ($broker.HasExited -or $timer.Elapsed.TotalSeconds -gt $seconds) { throw 'Service upgrade failed' }
    }
}

function Start-ServiceUpgrade {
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
        $script:broker = Start-Process -FilePath $program -Verb RunAs -WindowStyle Hidden -PassThru -WorkingDirectory $payload -ArgumentList "--upgrade $oldHash $hash $token $sid"
        Wait-ServicePhase 'ready' 30
        $script:nextHash = $hash
    } finally {
        if ($guard) { $guard.Dispose() }
        $appLock.Dispose()
        $dllLock.Dispose()
    }
}

# Only snapshot the known installer footprint. Never copy user configuration.
$oldHash = (Get-FileDigest $exe).ToLowerInvariant()
# A busy CLI or uninstaller can be detected while the old tray is still usable.
foreach ($name in 'mrctl.exe','uninstall.exe') {
    if (!$installed -and $name -eq 'uninstall.exe') { continue }
    $path = Get-UpdatePath $root $name
    if ([IO.File]::Exists($path)) {
        try { [IO.File]::Open($path, 'Open', 'Write', 'None').Dispose() }
        catch { [Console]::WriteLine('BUSY'); exit 1 }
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
        [Console]::WriteLine('DENIED')
        exit 1
    }
}
[Console]::WriteLine('READY')
$begun = $false
$launched = $null
try {
    if ([Console]::ReadLine() -cne 'INSTALL') { exit 1 }
    if ($manual) {
        for ($i=0; $i -lt 360; $i++) {
            $running = Get-Process -Name mini-remote -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $exe }
            if (!$running) { break }
            Start-Sleep -Milliseconds 250
        }
        if ($running) { exit 1 }
    } elseif (!$parent.WaitForExit(30000)) { exit 1 }
    if ((Test-RegisteredCopy) -ne $installed -or (Get-FileDigest $exe) -ne $oldHash) { throw 'Installation changed' }
    if ($broker -and $broker.HasExited) { throw 'Service helper exited' }
    $begun = $true
    if ($installed) {
        $process = Start-LocalProcess $setup '/S' $stage.FullName
        $process.WaitForExit()
        $locked.Dispose()
        if ($process.ExitCode -ne 0 -or !(Test-RegisteredCopy) -or
            (Get-ItemProperty -LiteralPath $key).DisplayVersion -ne $version) { throw 'Setup failed' }
    } else {
        Install-PortableFiles
    }
    if ([Diagnostics.FileVersionInfo]::GetVersionInfo($exe).ProductVersion -ne $version) { throw 'Version mismatch' }
    if ($broker) {
        if ((Get-FileDigest $exe) -ne $nextHash) { throw 'Service mismatch' }
        [void]$events.go.Set()
        Wait-ServicePhase 'live' 130
    }
    $ticket = [guid]::NewGuid().ToString('N')
    $started = [Threading.EventWaitHandle]::new($false, 'ManualReset', "Local\mini-remote-$ticket-desktop")
    $launched = Start-LocalProcess $exe "--upgrade-check $ticket" $root
    for ($i=0; !$started.WaitOne(200); $i++) {
        if ($launched.HasExited -or $i -ge 149) { throw 'New desktop did not start' }
    }
    if ($launched.WaitForExit(500)) { throw 'New desktop exited' }
    if ($broker) {
        [void]$events.commit.Set()
        if (!$broker.WaitForExit(90000) -or $broker.ExitCode) { throw 'Service did not commit' }
    }
} catch {
    $message = '更新失败，已尝试恢复原版本。请检查远控服务。备份目录为 ' + $stage.FullName
    try {
        if ($broker) { [void]$events.abort.Set(); [void]$broker.WaitForExit(120000) }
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
        if ((Get-FileDigest $exe) -eq $oldHash) { $null = Start-LocalProcess $exe '--tray' $root }
        if ($broker -and $broker.ExitCode -eq 8) { throw 'Service rollback failed' }
    } catch { $message = '未能完整恢复，请检查程序和远控服务。备份目录为 ' + $stage.FullName }
    Add-Type -AssemblyName System.Windows.Forms
    [void][Windows.Forms.MessageBox]::Show($message, 'mini-remote')
    exit 1
} finally {
    if ($broker -and !$broker.HasExited) { [void]$events.abort.Set() }
}
$stage.Refresh()
if ($stage.Parent.FullName -eq $root -and $stage.Name -match '^\.mini-update-[a-zA-Z0-9]+$' -and
    !($stage.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
    [IO.Directory]::Delete($stage.FullName, $true)
}
