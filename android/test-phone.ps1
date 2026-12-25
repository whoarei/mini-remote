# A separate app, no main-app permissions, no invitations, desktop test or screenshots.
param(
    [Parameter(Mandatory)][string]$Serial,
    [switch]$SkipNative,
    [switch]$SkipInstall,
    [switch]$ForegroundLaunch
)
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
Set-Location (Split-Path $PSScriptRoot)
if ($Serial -notmatch '^[a-zA-Z0-9_.:-]+$' -or $Serial -like 'emulator-*' -or
    (adb -s $Serial shell getprop ro.product.cpu.abi).Trim() -ne 'arm64-v8a') {
    throw 'Pass the serial of an authorized ARM64 test phone'
}
if (!$SkipInstall) {
    if (!$SkipNative) { & "$PSScriptRoot/build-native.ps1" -Abi arm64-v8a -WithTestPeer }
    & "$PSScriptRoot/gradlew.bat" -p android --console=plain -PtestAbi=arm64-v8a :app:assembleLab :app:assembleLabAndroidTest
    foreach ($file in 'lab/app-lab.apk','androidTest/lab/app-lab-androidTest.apk') {
        $response = adb -s $Serial install -r -t "android/app/build/outputs/apk/$file"
        if (!($response -match 'Success')) { throw "$response" }
    }
}
$case = 'org.miniremote.ProtocolTest#stage2LiveViewerAndBackground'
$runner = 'org.miniremote.lab.test/androidx.test.runner.AndroidJUnitRunner'
if ($ForegroundLaunch) {
    # Some OEM builds require the public launcher to be opened in the foreground
    # after the test runner has started. This doesn't change any system settings.
    $log = "$pwd/.cache/android/phone-instrumentation.txt"
    $adbPath = (Get-Command adb.exe).Source
    $proc = Start-Process -WindowStyle Hidden -FilePath $adbPath -PassThru -RedirectStandardOutput $log -RedirectStandardError "$log.err" -ArgumentList @(
        '-s',$Serial,'shell','am','instrument','-w','-e','delay_msec','1600','-e','class',$case,$runner
    )
    Start-Sleep -Seconds 4
    if (!$proc.HasExited) { adb -s $Serial shell am start -W -n org.miniremote.lab/org.miniremote.MainActivity }
    if (!$proc.WaitForExit(120000)) { throw 'Test timeout' }
    $result = Get-Content -Encoding utf8 $log
} else {
    $result = adb -s $Serial shell am instrument -w -e class $case $runner
}
$result
if (!($result -match '^OK \(1 test\)')) { throw 'Phone regression test failed' }
