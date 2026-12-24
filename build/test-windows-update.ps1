# End-to-end handoff using the actual PowerShell 5 helper and NSIS template.
# All EXEs are inert fixtures; use a unique HKCU subtree and shortcut.
[CmdletBinding()]
param()
$ErrorActionPreference='Stop'
$PSNativeCommandUseErrorActionPreference=$true
$repo=(Resolve-Path "$PSScriptRoot/..").Path
$cache=(Resolve-Path "$repo/.cache").Path
$id=[guid]::NewGuid().ToString('N')
$work=(New-Item -ItemType Directory -Path "$cache/upgrade-$id").FullName
$reg="Software\mini-remote-test-$id"
$registered="HKCU:\$reg\Uninstall"
$shortcut=Join-Path ([Environment]::GetFolderPath('Programs')) "mini-remote-test-$id.lnk"
$install="$work\安装 temp"
$portable="$work\Portable User"
$source="$work\source"
$version=(Get-Content "$repo/client/tauri.conf.json" -Raw | ConvertFrom-Json).version
$old='0.29.2'
$stockKey='Software\Microsoft\Windows\CurrentVersion\Uninstall\mini-remote'
$helper=[IO.File]::ReadAllText("$repo\client\src\update.ps1").Replace($stockKey,"$reg\Uninstall")
# Never display a failure dialog in the test runner.
$helper=$helper -replace '(?m)^ *\[void\]\[Windows.Forms.MessageBox\].*$', '    [Console]::WriteLine("ERROR")'
$helper=$helper.Replace('HKLM:\SYSTEM\CurrentControlSet\Services\MiniRemoteSession',"HKCU:\$reg\NoService")
$helper=$helper.Replace(' -Verb RunAs ', ' ')
if ($helper.Contains('RunAs') -or $helper.Contains('HKLM:')) { throw 'Unsafe test helper' }
# Keep the deliberately unresponsive desktop case short.
$helper=$helper.Replace('$i -ge 149', '$i -ge 4')
$encoded=[Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes($helper))
$refusals=@{
    denied=@(1,'service_exit')
    legacy=@(6,'preflight_failed')
    elevation=@(9,'uac_account_mismatch')
    busy=@(30,'upgrade_busy')
    missing=@(31,'service_unavailable')
    path=@(32,'service_path_mismatch')
    integrity=@(33,'service_digest_mismatch')
    stopped=@(34,'service_stopped')
    listener=@(35,'listener_missing')
    stage=@(36,'service_stage_failed')
    owner=@(37,'service_owner_mismatch')
    unknownversion=@(38,'service_version_unreadable')
    newer=@(39,'service_newer')
}

function New-Stub([string]$path,[string]$v) {
    $code=@"
using System;
using System.IO;
using System.Reflection;
using System.Threading;
[assembly: AssemblyFileVersion("$v.0")]
[assembly: AssemblyInformationalVersion("$v")]
class Stub {
  static void Main(string[] args) {
    if (args.Length == 1 && args[0]=="wait") System.Threading.Thread.Sleep(30000);
    else if (args.Length == 1 && args[0]=="--export-broker") {
      File.Copy(Assembly.GetExecutingAssembly().Location, "MiniRemoteSession.exe");
    }
    else if (args.Length == 5 && args[0]=="--upgrade") {
      string prefix = @"Local\mini-remote-"+args[3]+"-";
      var abort = EventWaitHandle.OpenExisting(prefix+"abort");
      var ready = EventWaitHandle.OpenExisting(prefix+"ready");
      var go = EventWaitHandle.OpenExisting(prefix+"go");
      var live = EventWaitHandle.OpenExisting(prefix+"live");
      var commit = EventWaitHandle.OpenExisting(prefix+"commit");
      var refusal = Environment.GetEnvironmentVariable("TEST_BROKER_EXIT");
      if (!String.IsNullOrEmpty(refusal)) Environment.Exit(int.Parse(refusal));
      ready.Set();
      if (WaitHandle.WaitAny(new WaitHandle[]{abort,go}, 12000)!=1) Environment.Exit(2);
      if (Environment.GetEnvironmentVariable("TEST_CASE")=="rollback") Environment.Exit(5);
      live.Set();
      if (WaitHandle.WaitAny(new WaitHandle[]{abort,commit}, 12000)!=1) Environment.Exit(3);
      File.WriteAllText(Path.Combine(Environment.GetEnvironmentVariable("TEST_ROOT"),"service.ok"),args[2]);
    }
    else if (args.Length == 2 && args[0]=="--upgrade-check") {
      if (Environment.GetEnvironmentVariable("TEST_CASE")=="startup") Environment.Exit(1);
      if (Environment.GetEnvironmentVariable("TEST_CASE")=="timeout") {
        System.Threading.Thread.Sleep(5000);
        Environment.Exit(1);
      }
      File.WriteAllText("started.ok","$v");
      EventWaitHandle.OpenExisting(@"Local\mini-remote-"+args[1]+"-desktop").Set();
      System.Threading.Thread.Sleep(900);
    }
  }
}
"@
    [IO.File]::WriteAllText("$work\stub.cs",$code)
    & "$env:SystemRoot\Microsoft.NET\Framework64\v4.0.30319\csc.exe" /nologo /target:winexe "/out:$path" "$work\stub.cs"
}
function Get-Digest([string]$file) {
    (Get-FileHash -LiteralPath $file -Algorithm SHA256).Hash.ToLowerInvariant()
}
function New-PortableStage([string]$root) {
    $dir=(New-Item -ItemType Directory -Path "$root\.mini-update-$([guid]::NewGuid().ToString('N'))").FullName
    $payload="$dir\payload"
    New-Item -ItemType Directory -Path "$payload\plugins" | Out-Null
    Copy-Item -LiteralPath "$source\mini-remote.exe" -Destination $payload
    [IO.File]::WriteAllText("$payload\plugins\new.dll",'new component')
    [IO.File]::WriteAllText("$payload\datachannel.dll",'new')
    $items=foreach($file in 'mini-remote.exe','plugins/new.dll','datachannel.dll'){
        @{path=$file;hash=(Get-Digest "$payload\$file");new=($file -like 'plugins*')}
    }
    $removed=foreach($file in 'obsolete.dll','modified.txt'){
        @{path=$file;hash=(Get-Digest "$root\obsolete.dll");new=$false}
    }
    [IO.File]::WriteAllText("$dir\plan.json",(@{install=$items;retire=$removed}|ConvertTo-Json -Depth 4 -Compress))
    return $dir
}
function Test-Handoff([string]$root,[string]$stage,[string]$kind,[string]$expected,[switch]$Tamper,[switch]$Manual) {
    $file=if($kind -eq 'zip'){"$stage\plan.json"}else{"$stage\mini-remote-update.exe"}
    $digest=Get-Digest $file
    if($Tamper){[IO.File]::AppendAllText($file,'changed')}
    $parent=Start-Process -FilePath "$root\mini-remote.exe" -ArgumentList 'wait' -WindowStyle Hidden -PassThru
    $info=[Diagnostics.ProcessStartInfo]::new("$env:SystemRoot\System32\WindowsPowerShell\v1.0\powershell.exe")
    $info.UseShellExecute=$false
    $info.CreateNoWindow=$true
    $info.RedirectStandardOutput=$true
    $info.RedirectStandardError=$true
    $info.RedirectStandardInput=$true
    $info.Arguments='-NoProfile -NonInteractive -Command "& ([scriptblock]::Create([Text.Encoding]::UTF8.GetString([Convert]::FromBase64String([Console]::ReadLine()))))"'
    $info.Environment['MINI_PID']=if($Manual){'0'}else{[string]$parent.Id}
    $info.Environment['TEST_CASE']=$expected
    $refusal=$refusals[$expected]
    $info.Environment['TEST_BROKER_EXIT']=if($refusal){[string]$refusal[0]}else{''}
    $info.Environment['TEST_ROOT']=$root
    $info.Environment['LOCALAPPDATA']="$stage-logs"
    $log="$stage-logs\mini-remote\logs\upgrade.jsonl"
    if ($expected -in 'timeout','startup') {
        $null = [IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($log))
        $full = [IO.File]::Create($log)
        $full.SetLength(4000000)
        $full.Dispose()
        if ($expected -eq 'timeout') {
            [IO.File]::WriteAllText([IO.Path]::ChangeExtension($log,'prev'), 'previous rotation')
        }
    }
    $info.Environment['MINI_STAGE']=$stage
    $info.Environment['MINI_KIND']=$kind
    $info.Environment['MINI_VERSION']=$version
    $info.Environment['MINI_DIGEST']=$digest
    $proc=[Diagnostics.Process]::Start($info)
    try {
        $proc.StandardInput.WriteLine($encoded)
        $err=$proc.StandardError.ReadToEndAsync()
        $ready=$proc.StandardOutput.ReadLineAsync()
        if(!$ready.Wait(15000)){throw 'Timed out before handoff'}
        $line=$ready.Result
        if($parent.HasExited){throw 'Parent closed before checks completed'}
        if ($line -eq 'READY' -and $expected -ne 'cancel') { $proc.StandardInput.WriteLine('INSTALL') }
        $proc.StandardInput.Close()
        $parent.Kill()
        $parent.WaitForExit()
        if(!$proc.WaitForExit(30000)){ throw 'Timed out after handoff' }
        $tail=$proc.StandardOutput.ReadToEnd()
        if ($expected -eq 'fail' -and $kind -eq 'setup') {
            if ($line -ne 'BUSY' -or $proc.ExitCode -eq 0) { throw "Expected busy [$line] $tail" }
        }elseif ($refusal) {
            if ($line -ne "DENIED $($refusal[1])" -or $proc.ExitCode -eq 0) { throw "Expected $expected refusal [$line] $tail" }
        }elseif ($expected -eq 'reject') {
            if($line -eq 'READY' -or $proc.ExitCode -eq 0){throw 'Unsafe package accepted'}
        }elseif($line -ne 'READY' -or (($expected -eq 'pass') -ne ($proc.ExitCode -eq 0))){
            throw "Unexpected $kind $expected result [$line] $tail $($err.Result)"
        }
        if ($expected -in 'timeout','startup' -and [IO.FileInfo]::new([IO.Path]::ChangeExtension($log,'prev')).Length -ne 4000000) {
            throw 'Upgrade log did not rotate'
        }
        $raw=[IO.File]::ReadAllText($log)
        if ($raw.Contains($root) -or $raw.Contains($digest) -or $raw -match 'S-1-[0-9]|[a-fA-F0-9]{32}') {
            throw 'Upgrade log contains a path, digest, SID or token'
        }
        $records = @(Get-Content -LiteralPath $log | ForEach-Object { ConvertFrom-Json $_ })
        if (!$records.Count -or ($records | Where-Object { !$_.ts_ms -or $_.role -ne 'upgrade' -or !$_.fields.phase -or $_.fields.version -ne $version })) {
            throw 'Missing or malformed upgrade log'
        }
        $reason = switch ($expected) {
            'timeout' { 'desktop_timeout' }
            'startup' { 'desktop_exit' }
            'rollback' { 'service_exit' }
            'cancel' { 'no_commit' }
            { $refusal } { $refusal[1] }
            'pass' { 'confirmed' }
            'fail' { if ($kind -eq 'setup') { 'file_busy' } else { 'operation_failed' } }
            'reject' { if ($Tamper) { if ($kind -eq 'setup') { 'setup_verification' } else { 'plan_digest' } } else { 'file_conflict' } }
        }
        if ($reason -notin $records.fields.reason) { throw "Missing $kind $expected reason $reason in $raw" }
        if ($refusal) {
            if ($records[-2].event -ne 'service_exit' -or $records[-1].event -ne 'upgrade_failed' -or
                'await_commit' -in $records.fields.phase) { throw "Unexpected preflight result $raw" }
            foreach ($item in $records[-2,-1]) {
                if ($item.fields.phase -ne 'service_preflight' -or $item.fields.code -ne $refusal[0] -or
                    $item.fields.reason -ne $refusal[1]) {throw "Lost broker exit during $expected preflight: $raw"}
            }
        }
        if ($expected -eq 'timeout' -and !($records | Where-Object { $_.fields.reason -eq 'desktop_timeout' -and $_.fields.phase -eq 'desktop_check' })) {
            throw 'Missing timeout phase'
        }
        if ($expected -in 'timeout','startup','rollback' -and $records[-1].event -ne 'upgrade_restored') {
            throw "Missing recovery result for $expected"
        }
        if($expected -eq 'pass'){
            for($i=0; $i -lt 100 -and !(Test-Path -LiteralPath "$root\started.ok"); $i++){Start-Sleep -Milliseconds 50}
            if([IO.File]::ReadAllText("$root\started.ok") -ne $version -or (Test-Path -LiteralPath $stage)){
                throw 'No successful restart or temporary directory cleanup'
            }
        }
    }finally{
        foreach($p in $parent,$proc){if(!$p.HasExited){$p.Kill();$p.WaitForExit()};$p.Dispose()}
    }
}

try {
    New-Item -ItemType Directory -Path $install,$portable,"$source\licenses" | Out-Null
    New-Stub "$source\mini-remote.exe" $version
    New-Stub "$portable\mini-remote.exe" $old
    Copy-Item -LiteralPath "$portable\mini-remote.exe" -Destination $install
    foreach($file in 'mrctl.exe','datachannel.dll'){[IO.File]::WriteAllText("$source\$file",'new')}
    [IO.File]::WriteAllText("$source\licenses\mini-remote-files.txt",'test')
    [IO.File]::WriteAllText("$install\mrctl.exe",'old')
    $template=[IO.File]::ReadAllText("$repo\build\windows.nsi")
    $template=$template.Replace('Software\mini-remote"',"$reg\Settings"+'"').Replace($stockKey,"$reg\Uninstall")
    $template=$template.Replace('Software\Microsoft\Windows\CurrentVersion\Run',"$reg\Run")
    $template=$template.Replace('mini-remote (x64).lnk',"mini-remote-test-$id.lnk").Replace('..\client\icons',"$repo\client\icons")
    $template=$template.Replace('$LOCALAPPDATA\Programs\mini-remote',$install)
    if($template.Contains($stockKey) -or $template.Contains('Software\Microsoft\Windows\CurrentVersion\Run') -or
       $template.Contains('Software\mini-remote"') -or $template.Contains('mini-remote (x64).lnk')){throw 'Unsafe fixture'}
    [IO.File]::WriteAllText("$work\setup.nsi",$template)
    & "$cache\nsis-3.13\Bin\makensis.exe" /V2 /WX /INPUTCHARSET UTF8 "/DVERSION=$version" "/DSOURCE=$source" "/DOUTPUT=$work\mini-remote-update.exe" "$work\setup.nsi"
    $extract=(New-Item -ItemType Directory -Path "$install\.mini-update-probe").FullName
    Copy-Item -LiteralPath "$work\mini-remote-update.exe" -Destination $extract
    $probe=Start-Process -FilePath "$extract\mini-remote-update.exe" -ArgumentList '/S /MR-STAGE' -WindowStyle Hidden -Wait -PassThru
    if ($probe.ExitCode -or (Test-Path $registered) -or (Get-Digest "$extract\payload\mini-remote.exe") -ne (Get-Digest "$source\mini-remote.exe")) {throw "Unsafe service payload extraction exit=$($probe.ExitCode) registry=$(Test-Path $registered) payload=$(Test-Path $extract\payload\mini-remote.exe)"}
    New-Item -Path $registered -Force | Out-Null
    New-ItemProperty -Path $registered -Name InstallLocation -Value $install | Out-Null
    New-ItemProperty -Path $registered -Name DisplayVersion -Value $old | Out-Null
    New-Item -Path "HKCU:\$reg\NoService" | Out-Null
    foreach($test in @($refusals.Keys)+@('reject','cancel','fail','rollback','startup','timeout','pass')){
        $stage=(New-Item -ItemType Directory -Path "$install\.mini-update-$test").FullName
        Copy-Item -LiteralPath "$work\mini-remote-update.exe" -Destination $stage
        $lock=if($test -eq 'fail'){[IO.File]::OpenRead("$install\mrctl.exe")}
        try{Test-Handoff $install $stage setup $test -Tamper:($test -eq 'reject') -Manual:($test -eq 'pass')}
        finally{if($lock){$lock.Dispose()}}
        if($test -ne 'pass' -and [Diagnostics.FileVersionInfo]::GetVersionInfo("$install\mini-remote.exe").ProductVersion -ne $old){throw 'Failed upgrade replaced old EXE'}
    }
    if (!(Test-Path "$install\uninstall.exe") -or !(Test-Path -LiteralPath $shortcut) -or
        (Get-ItemPropertyValue $registered DisplayVersion) -ne $version){throw 'NSIS did not refresh installation'}
    if ([IO.File]::ReadAllText("$install\service.ok") -ne (Get-Digest "$install\mini-remote.exe")) { throw 'Service did not commit' }
    'NSIS: service preflight refusals, cancellation, service rollback, locked CLI, desktop timeout, redacted logs, legacy setup and service commit passed'

    Start-Sleep -Milliseconds 800
    foreach($file in 'datachannel.dll','obsolete.dll'){[IO.File]::WriteAllText("$portable\$file",'old')}
    foreach($file in 'modified.txt','personal.txt'){[IO.File]::WriteAllText("$portable\$file",'personal')}
    Test-Handoff $portable (New-PortableStage $portable) zip reject -Tamper
    New-Item -ItemType Directory -Path "$portable\plugins" | Out-Null
    [IO.File]::WriteAllText("$portable\plugins\new.dll",'user copy')
    Test-Handoff $portable (New-PortableStage $portable) zip reject
    if ([IO.File]::ReadAllText("$portable\plugins\new.dll") -ne 'user copy'){throw 'New component overwrote an unrelated file'}
    Remove-Item -LiteralPath "$portable\plugins\new.dll"
    [IO.Directory]::Delete("$portable\plugins")
    $lock=[IO.File]::OpenRead("$portable\datachannel.dll")
    try{Test-Handoff $portable (New-PortableStage $portable) zip fail}finally{$lock.Dispose()}
    if ((Test-Path "$portable\plugins") -or [Diagnostics.FileVersionInfo]::GetVersionInfo("$portable\mini-remote.exe").ProductVersion -ne $old){throw 'Rollback failed'}
    Test-Handoff $portable (New-PortableStage $portable) zip pass
    if ((Test-Path "$portable\obsolete.dll") -or [IO.File]::ReadAllText("$portable\plugins\new.dll") -ne 'new component'){throw 'Incorrect component set'}
    foreach($file in 'modified.txt','personal.txt'){if([IO.File]::ReadAllText("$portable\$file") -ne 'personal'){throw 'Changed user file'}}
    Start-Sleep -Milliseconds 800
    if ([IO.File]::ReadAllText("$portable\service.ok") -ne (Get-Digest "$portable\mini-remote.exe")) { throw 'Portable service did not commit' }
    'ZIP: integrity, conflict, rollback, new components, retirement and preservation passed'

    # Rehearse the 0.30.2 recovery path after the owner has removed the
    # mismatched service. A normal online Setup must not recreate it.
    Remove-Item -LiteralPath "HKCU:\$reg\NoService"
    Remove-Item -LiteralPath "$install\service.ok","$install\started.ok"
    New-Stub "$install\mini-remote.exe" '0.30.2'
    Set-ItemProperty -LiteralPath $registered -Name DisplayVersion -Value '0.30.2'
    $stage=(New-Item -ItemType Directory -Path "$install\.mini-update-absent").FullName
    Copy-Item -LiteralPath "$work\mini-remote-update.exe" -Destination $stage
    Test-Handoff $install $stage setup pass
    if ((Test-Path -LiteralPath "$install\service.ok") -or (Get-ItemPropertyValue $registered DisplayVersion) -ne $version -or
        (Get-Content -LiteralPath "$stage-logs\mini-remote\logs\upgrade.jsonl" -Raw) -match 'service_payload|authorization|service_replace') {
        throw 'Upgrade with no registered service unexpectedly entered the service path'
    }
    Start-Sleep -Milliseconds 800
    'NSIS: online update from 0.30.2 with no registered service passed'
}finally{
    if($reg -notmatch '^Software\\mini-remote-test-[0-9a-f]{32}$'){throw 'Unexpected test registry path'}
    if(Test-Path -LiteralPath "HKCU:\$reg"){Remove-Item -LiteralPath "HKCU:\$reg" -Recurse -Force}
    if(Test-Path -LiteralPath $shortcut){Remove-Item -LiteralPath $shortcut}
    $fixture=Get-Item -LiteralPath $work
    if($fixture.Parent.FullName -ne $cache -or $fixture.Name -ne "upgrade-$id" -or $fixture.LinkType){throw 'Unexpected test directory'}
    Remove-Item -LiteralPath $fixture.FullName -Recurse -Force
}
