param([string]$Serial = 'emulator-5556', [switch]$SkipNative)
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
Set-Location (Split-Path $PSScriptRoot)
if ($Serial -notmatch '^emulator-\d+$' -or (adb -s $Serial shell getprop ro.product.cpu.abi).Trim() -ne 'x86_64') { throw 'Select an x86_64 emulator' }
if (!$SkipNative) { & "$PSScriptRoot/build-native.ps1" -Abi x86_64 -WithTestPeer }
& "$PSScriptRoot/gradlew.bat" -p android --console=plain :app:testDebugUnitTest :app:assembleLab :app:assembleLabAndroidTest
foreach ($f in 'lab/app-lab.apk','androidTest/lab/app-lab-androidTest.apk') {
    $response = adb -s $Serial install -r -t "android/app/build/outputs/apk/$f"
    if (!($response -match 'Success')) { throw "$response" }
}
$events = cargo test --locked -p mini-core --lib --no-run --message-format=json | ForEach-Object { $_ | ConvertFrom-Json }
$exe = ($events | Where-Object { $_.executable -and $_.target.name -eq 'mini_core' }).executable
if (!$exe) {throw 'Cannot find desktop test peer'}
$log = "$pwd/.cache/android/desktop.log"
$previous = $env:MINI_REMOTE_TEST_PEER
try {
    $env:MINI_REMOTE_TEST_PEER='1'
    $peer = Start-Process -FilePath $exe -ArgumentList '--ignored','--exact','chat::tests::stream::android::android_roundtrip','--nocapture' -WindowStyle Hidden -PassThru -RedirectStandardOutput $log -RedirectStandardError "$log.err"
    for ($i=0; $i -lt 100 -and !$peer.HasExited; $i++) {
        if (Select-String -Quiet 'ANDROID_PEER_READY' -Path $log) { break }
        Start-Sleep -Milliseconds 100
    }
    if ($peer.HasExited -or $i -eq 100) { throw "Desktop test peer unavailable. See $log and $log.err" }
    $result = adb -s $Serial shell am instrument -w -e desktop 1 org.miniremote.lab.test/androidx.test.runner.AndroidJUnitRunner
    $result
    if (!($result -match '^OK \(\d+ tests\)')) { throw 'Android instrumentation failed' }
    if (!$peer.WaitForExit(10000) -or $peer.ExitCode -ne 0) { throw "Desktop verification failed. See $log and $log.err" }
    Get-Content $log
} finally {
    $env:MINI_REMOTE_TEST_PEER=$previous
    if ($peer -and !$peer.HasExited) { $peer.Kill() }
}
