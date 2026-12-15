# Run against a built portable package. -Menu additionally requires an unlocked
# Explorer desktop with an accessible notification area.
[CmdletBinding()]
param([switch]$Stage, [switch]$Menu)
$ErrorActionPreference = 'Stop'
$out = if ($Stage) { '.cache/candidate' } else { 'dist' }
$exe = (Resolve-Path -LiteralPath "$PSScriptRoot/../$out/windows-x64/mini-remote.exe").Path

Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
using System.Text;
public static class MiniTrayTest {
    [DllImport("user32", CharSet=CharSet.Unicode)]
    static extern IntPtr FindWindowEx(IntPtr parent, IntPtr after, string cls, string title);
    [DllImport("user32")] static extern uint GetWindowThreadProcessId(IntPtr h, out int pid);
    [DllImport("user32")] public static extern bool IsWindowVisible(IntPtr h);
    [DllImport("user32")] public static extern bool IsIconic(IntPtr h);
    [DllImport("user32")] static extern bool PostMessageW(IntPtr h, int msg, IntPtr w, IntPtr l);
    [DllImport("user32")] static extern IntPtr SendMessageW(IntPtr h, int msg, IntPtr w, IntPtr l);
    [DllImport("user32")] static extern int GetMenuItemCount(IntPtr menu);
    [DllImport("user32")] static extern int GetMenuItemID(IntPtr menu, int index);
    [DllImport("user32", CharSet=CharSet.Unicode)]
    static extern int GetMenuString(IntPtr menu, int index, StringBuilder name, int cap, int flags);

    public static IntPtr Find(int pid, string cls, string title) {
        IntPtr h = IntPtr.Zero;
        while ((h = FindWindowEx(IntPtr.Zero, h, String.IsNullOrEmpty(cls) ? null : cls,
                    String.IsNullOrEmpty(title) ? null : title)) != IntPtr.Zero) {
            GetWindowThreadProcessId(h, out int owner);
            if (pid == 0 || owner == pid) return h;
        }
        return IntPtr.Zero;
    }
    public static void Post(int pid, IntPtr h, int msg, int w, int l) {
        GetWindowThreadProcessId(h, out int owner);
        if (owner != pid || !PostMessageW(h, msg, (IntPtr)w, (IntPtr)l))
            throw new Exception("Failed to post message to the test window");
    }
    public static int Command(int pid, string label) {
        var popup = Find(pid, "#32768", null);
        if (popup == IntPtr.Zero) return -1;
        var menu = SendMessageW(popup, 0x01E1, IntPtr.Zero, IntPtr.Zero); // MN_GETHMENU
        for (int i = 0; i < GetMenuItemCount(menu); ++i) {
            var text = new StringBuilder(128);
            GetMenuString(menu, i, text, text.Capacity, 0x400); // MF_BYPOSITION
            if (text.ToString().Replace("&", "") == label) return GetMenuItemID(menu, i);
        }
        return -1;
    }
}
'@

function Wait-TrayState([string]$Description, [scriptblock]$Test) {
    $timer = [Diagnostics.Stopwatch]::StartNew()
    while ($timer.Elapsed.TotalSeconds -lt 15) {
        if ($app.HasExited) { throw "Exited while waiting for $Description" }
        if (& $Test) { return }
        Start-Sleep -Milliseconds 100
    }
    throw "Timed out waiting for $Description"
}

function Show-TrayInstance {
    $second = Start-Process -FilePath $exe -WindowStyle Hidden -PassThru
    try {
        if (!$second.WaitForExit(15000) -or $second.ExitCode -ne 0) { throw 'Second launch did not forward' }
        Wait-TrayState 'original window to restore' {
            [MiniTrayTest]::IsWindowVisible($main) -and ![MiniTrayTest]::IsIconic($main)
        }
    } finally {
        if (!$second.HasExited) { $second.Kill() }
    }
}

# Never wake or close a user's existing single-instance application.
$identifier = (Get-Content "$PSScriptRoot/../client/tauri.conf.json" -Raw | ConvertFrom-Json).identifier
if ([MiniTrayTest]::Find(0, "$identifier-sic", '') -ne 0 -or
    (Get-Process mini-remote -ErrorAction SilentlyContinue | Where-Object Path -eq $exe)) {
    throw 'Close the running tray instance before testing'
}

$app = Start-Process -FilePath $exe -ArgumentList '--tray' -WindowStyle Hidden -PassThru
try {
    Wait-TrayState 'tray and launcher windows' {
        [MiniTrayTest]::Find($app.Id, 'tray_icon_app', '') -ne 0 -and
        [MiniTrayTest]::Find($app.Id, '', 'mini-remote') -ne 0
    }
    $main = [MiniTrayTest]::Find($app.Id, '', 'mini-remote')
    $tray = [MiniTrayTest]::Find($app.Id, 'tray_icon_app', '')
    if ([MiniTrayTest]::IsWindowVisible($main)) { throw '--tray showed a window' }
    Show-TrayInstance
    [MiniTrayTest]::Post($app.Id, $main, 0x112, 0xF020, 0) # WM_SYSCOMMAND, SC_MINIMIZE
    Wait-TrayState 'minimize to tray' { ![MiniTrayTest]::IsWindowVisible($main) }
    Show-TrayInstance
    [MiniTrayTest]::Post($app.Id, $main, 0x10, 0, 0) # WM_CLOSE
    Wait-TrayState 'close to tray' { ![MiniTrayTest]::IsWindowVisible($main) }
    Show-TrayInstance
    if ($Menu) {
        [MiniTrayTest]::Post($app.Id, $main, 0x10, 0, 0)
        Wait-TrayState 'hide before double-click' { ![MiniTrayTest]::IsWindowVisible($main) }
        # tray-icon 0.27 uses notification callback 6002. No global mouse or keyboard input.
        [MiniTrayTest]::Post($app.Id, $tray, 6002, 0, 0x203) # WM_LBUTTONDBLCLK
        Wait-TrayState 'tray double-click' { [MiniTrayTest]::IsWindowVisible($main) }
        [MiniTrayTest]::Post($app.Id, $tray, 6002, 0, 0x205) # WM_RBUTTONUP
        Wait-TrayState 'right-click menu' { [MiniTrayTest]::Command($app.Id, '退出 mini-remote') -gt 0 }
        $exitId = [MiniTrayTest]::Command($app.Id, '退出 mini-remote')
        if ($exitId -le 0) { throw 'Exit menu disappeared' }
        [MiniTrayTest]::Post($app.Id, $tray, 0x1F, 0, 0) # WM_CANCELMODE
        [MiniTrayTest]::Post($app.Id, $tray, 0x111, $exitId, 0) # WM_COMMAND
        if (!$app.WaitForExit(10000) -or $app.ExitCode -ne 0) { throw 'Tray exit failed' }
    }
} finally {
    if (!$app.HasExited) { $app.Kill(); $app.WaitForExit() }
}
