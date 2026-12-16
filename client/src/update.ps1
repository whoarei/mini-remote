# Embedded by update.rs and run with the same user permissions as mini-remote.
$ErrorActionPreference = 'Stop'
$parent = [Diagnostics.Process]::GetProcessById([int]$env:MINI_PID)
$stage = [IO.DirectoryInfo]::new($env:MINI_STAGE)
$root = $stage.Parent.FullName
$exe = [IO.Path]::Combine($root, 'mini-remote.exe')
if ($stage.Name -notmatch '^\.mini-update-[a-zA-Z0-9]+$' -or
    $parent.MainModule.FileName -ne $exe -or
    ($stage.Attributes -band [IO.FileAttributes]::ReparsePoint)) { exit 1 }
$licenses = [IO.Path]::Combine($root, 'licenses')
[IO.Directory]::CreateDirectory($licenses) | Out-Null
if ([IO.File]::GetAttributes($licenses) -band [IO.FileAttributes]::ReparsePoint) { exit 1 }
$files = @('datachannel.dll', 'mrctl.exe', 'mini-remote.exe')
foreach ($file in [IO.Directory]::GetFiles([IO.Path]::Combine($stage.FullName, 'licenses'), '*.txt')) {
    $files += [IO.Path]::Combine('licenses', [IO.Path]::GetFileName($file))
}
$changed = [Collections.Stack]::new()
[Console]::WriteLine('READY')
if (!$parent.WaitForExit(30000)) { exit 1 }
try {
    foreach ($name in $files) {
        $source = [IO.Path]::Combine($stage.FullName, $name)
        $target = [IO.Path]::Combine($root, $name)
        $backup = $source + '.previous'
        if ([IO.File]::Exists($target)) {
            [IO.File]::Replace($source, $target, $backup)
        } else {
            [IO.File]::Move($source, $target)
        }
        $changed.Push(@($target, $backup))
    }
    $null = [Diagnostics.Process]::Start([Diagnostics.ProcessStartInfo]@{
        FileName = $exe
        WorkingDirectory = $root
        UseShellExecute = $false
        CreateNoWindow = $true
    })
} catch {
    $message = '更新失败，请关闭其他 mini-remote 实例后重试。'
    try {
        foreach ($pair in $changed) {
            $target, $backup = $pair
            if ([IO.File]::Exists($backup)) {
                [IO.File]::Replace($backup, $target, $backup + '.failed')
            } else {
                [IO.File]::Delete($target)
            }
        }
    } catch {
        $message = '无法完整还原，请手动重新解压安装包。备份目录为 ' + $stage.FullName
    }
    Add-Type -AssemblyName System.Windows.Forms
    [Windows.Forms.MessageBox]::Show($message, 'mini-remote') | Out-Null
    exit 1
}
# Keep the installed apps entry current. A portable copy must not change it.
try {
    $key = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\mini-remote'
    if ((Get-ItemPropertyValue -LiteralPath $key -Name InstallLocation) -eq $root) {
        $version = [Diagnostics.FileVersionInfo]::GetVersionInfo($exe).ProductVersion
        Set-ItemProperty -LiteralPath $key -Name DisplayVersion -Value $version
    }
} catch {
    # Missing or read-only registration does not affect a successful update.
}
[IO.Directory]::Delete($stage.FullName, $true)
