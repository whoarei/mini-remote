Unicode true
RequestExecutionLevel user
ManifestDPIAware true
AllowSkipFiles off
SetCompressor /SOLID lzma
Name "mini-remote"
OutFile "${OUTPUT}"
InstallDir "$LOCALAPPDATA\Programs\mini-remote"
BrandingText "mini-remote ${VERSION}"

!include "MUI2.nsh"
!include "x64.nsh"
!include "FileFunc.nsh"
!include "WordFunc.nsh"

!define UNINSTALL_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\mini-remote"
!define RUN_KEY "Software\Microsoft\Windows\CurrentVersion\Run"
!define SETTINGS_KEY "Software\mini-remote"
!define LINK "mini-remote (x64).lnk"
!define MUI_ICON "..\client\icons\icon.ico"
!define MUI_UNICON "..\client\icons\icon.ico"

VIProductVersion "${VERSION}.0"
VIAddVersionKey "ProductName" "mini-remote"
VIAddVersionKey "FileDescription" "mini-remote 安装程序"
VIAddVersionKey "FileVersion" "${VERSION}"
VIAddVersionKey "ProductVersion" "${VERSION}"
VIAddVersionKey "LegalCopyright" "mini-remote contributors"

!define MUI_WELCOMEPAGE_TITLE "安装 mini-remote ${VERSION}"
!define MUI_WELCOMEPAGE_TEXT "将为当前用户安装并添加开始菜单快捷方式。首次安装默认登录后驻留托盘，可在程序中关闭自启动。$\r$\n$\r$\n安装位置$\r$\n$INSTDIR$\r$\n$\r$\n升级时请保持旧版运行，等待助手提示后再退出。运行需要 WebView2 和 Visual C++ x64 运行库。"
!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_INSTFILES
!define MUI_FINISHPAGE_RUN "$INSTDIR\mini-remote.exe"
!define MUI_FINISHPAGE_SHOWREADME
!define MUI_FINISHPAGE_SHOWREADME_TEXT "创建桌面快捷方式"
!define MUI_FINISHPAGE_SHOWREADME_NOTCHECKED
!define MUI_FINISHPAGE_SHOWREADME_FUNCTION CreateDesktopShortcut
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "SimpChinese"

Function .onInit
  ${IfNot} ${IsNativeAMD64}
    MessageBox MB_ICONSTOP|MB_OK "此安装包需要 Windows x64。" /SD IDOK
    Abort
  ${EndIf}
  SetRegView 64
  ; Private update copy, extract without modifying the installation.
  IfSilent 0 normalInit
  ${GetParameters} $1
  StrCmp $1 "/S /MR-STAGE" 0 normalInit
  ${GetFileName} "$EXEDIR" $1
  StrCpy $1 $1 13
  StrCmp $1 ".mini-update-" extractPayload
  Abort
  extractPayload:
  SetOutPath "$EXEDIR\payload"
  File "${SOURCE}\mini-remote.exe"
  File "${SOURCE}\datachannel.dll"
  IfErrors stageFailed
  SetErrorLevel 0
  Quit
  stageFailed:
  Abort
  normalInit:
  ; Repair and upgrade the registered copy even when launched with /D.
  ReadRegStr $0 HKCU "${UNINSTALL_KEY}" "InstallLocation"
  ${If} $0 != ""
    StrCpy $INSTDIR $0
  ${EndIf}
  ${If} ${FileExists} "$INSTDIR\mini-remote.exe"
    ${GetFileVersion} "$INSTDIR\mini-remote.exe" $0
    ${VersionCompare} $0 "${VERSION}.0" $1
    ${If} $1 == 1
      MessageBox MB_ICONSTOP|MB_OK "已安装更高版本的 mini-remote。" /SD IDOK
      Abort
    ${EndIf}
  ${EndIf}
FunctionEnd

; Check all binaries before changing any. Never terminate a live session.
!macro CheckUnlocked file
  ${If} ${FileExists} "$INSTDIR\${file}"
    System::Call 'kernel32::CreateFileW(w "$INSTDIR\${file}", i 0x40000000, i 0, p 0, i 3, i 0, p 0) p.r0'
    ${If} $0 == -1
      MessageBox MB_ICONSTOP|MB_OK "无法修改 ${file}。请退出 mini-remote 并检查目录写入权限后重试。" /SD IDOK
      Abort
    ${EndIf}
    System::Call 'kernel32::CloseHandle(p r0)'
  ${EndIf}
!macroend

Function CreateDesktopShortcut
  CreateShortcut "$DESKTOP\${LINK}" "$INSTDIR\mini-remote.exe"
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "DesktopShortcut" 1
FunctionEnd

Section
  ; Interactive upgrades can prepare while a legacy tray is still running.
  ; The inner /S never recurses.
  IfSilent ordinary
  ReadRegStr $0 HKCU "${UNINSTALL_KEY}" "InstallLocation"
  StrCmp $0 "$INSTDIR" 0 ordinary
  IfFileExists "$INSTDIR\mini-remote.exe" 0 ordinary
  MessageBox MB_YESNO|MB_DEFBUTTON2|MB_ICONQUESTION "是否使用升级助手？请先保存工作。助手会在断开前准备备份，并在需要时请求管理员授权。准备完成后按提示退出旧托盘，安装和重启将自动进行。旧版控制端需手动重连。选择否将取消安装。" IDYES assisted
  Abort
  assisted:
  InitPluginsDir
  SetOutPath "$PLUGINSDIR"
  File "${SOURCE}\mini-remote.exe"
  File "${SOURCE}\datachannel.dll"
  ExecWait '"$PLUGINSDIR\mini-remote.exe" --manual-update "$EXEPATH" "$INSTDIR"' $0
  StrCmp $0 0 0 failedAssistant
  SetErrorLevel 0
  Quit
  failedAssistant:
  Abort
  ordinary:
  !insertmacro CheckUnlocked "mini-remote.exe"
  !insertmacro CheckUnlocked "mrctl.exe"
  !insertmacro CheckUnlocked "datachannel.dll"
  !insertmacro CheckUnlocked "uninstall.exe"
  SetOutPath "$INSTDIR\licenses"
  File "${SOURCE}\licenses\*.txt"
  SetOutPath "$INSTDIR"
  File "${SOURCE}\mini-remote.exe"
  File "${SOURCE}\mrctl.exe"
  File "${SOURCE}\datachannel.dll"
  ; An explicit opt-out survives repair, upgrade and reinstall.
  ClearErrors
  ReadRegDWORD $0 HKCU "${SETTINGS_KEY}" "AutoStart"
  ${If} ${Errors}
    StrCpy $0 1
  ${EndIf}
  ClearErrors
  ${If} $0 == 1
    WriteRegStr HKCU "${RUN_KEY}" "mini-remote" '"$INSTDIR\mini-remote.exe" --tray'
  ${EndIf}
  WriteUninstaller "$INSTDIR\uninstall.exe"
  CreateShortcut "$SMPROGRAMS\${LINK}" "$INSTDIR\mini-remote.exe"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayName" "mini-remote"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayIcon" "$INSTDIR\mini-remote.exe"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "UninstallString" '"$INSTDIR\uninstall.exe"'
  WriteRegStr HKCU "${UNINSTALL_KEY}" "QuietUninstallString" '"$INSTDIR\uninstall.exe" /S'
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoRepair" 1
  ${If} ${Errors}
    MessageBox MB_ICONSTOP|MB_OK "无法完成安装。请检查当前用户的写入权限后重新安装。" /SD IDOK
    Abort
  ${EndIf}
SectionEnd

Section "Uninstall"
  SetRegView 64
  ReadRegStr $0 HKCU "${UNINSTALL_KEY}" "InstallLocation"
  ${If} $0 != $INSTDIR
    Abort
  ${EndIf}
  !insertmacro CheckUnlocked "mini-remote.exe"
  !insertmacro CheckUnlocked "mrctl.exe"
  !insertmacro CheckUnlocked "datachannel.dll"
  ReadRegStr $0 HKLM "SYSTEM\CurrentControlSet\Services\MiniRemoteSession" "ImagePath"
  ${If} $0 != ""
    MessageBox MB_YESNOCANCEL|MB_ICONQUESTION "检测到 Windows 无人值守服务。是否同时移除当前账户的服务？移除需要管理员确认。选择否会保留服务，卸载应用后仍可远控。" /SD IDCANCEL IDNO keepSessionService IDCANCEL quitUninstall
    ExecWait '"$INSTDIR\mini-remote.exe" --remove-session-service' $1
    StrCmp $1 0 keepSessionService
    MessageBox MB_OK|MB_ICONEXCLAMATION "未能移除无人值守服务。已取消卸载，您可以在「本机」页的「Windows 无人值守」区域中卸载服务后重试。" /SD IDOK
    quitUninstall:
    Abort
    keepSessionService:
  ${EndIf}
  ReadRegStr $0 HKCU "${RUN_KEY}" "mini-remote"
  ${If} $0 == '"$INSTDIR\mini-remote.exe" --tray'
    DeleteRegValue HKCU "${RUN_KEY}" "mini-remote"
  ${EndIf}
  MessageBox MB_YESNO|MB_DEFBUTTON2|MB_ICONQUESTION "是否同时清理当前用户的会话历史、加密图片、数据库快照、运行日志和图标缓存？安装版和便携版共享这些数据。设置、设备绑定、访问权限、导出的备份和接收文件将保留。" /SD IDNO IDNO keepHistory
  ExecWait '"$INSTDIR\mini-remote.exe" --cleanup-uninstall' $1
  StrCmp $1 0 keepHistory
  MessageBox MB_OK|MB_ICONEXCLAMATION "部分数据未能清理，请检查当前用户数据目录。" /SD IDOK
  keepHistory:
  Delete "$INSTDIR\mini-remote.exe"
  Delete "$INSTDIR\mrctl.exe"
  Delete "$INSTDIR\datachannel.dll"
  Delete "$INSTDIR\licenses\libdatachannel.txt"
  Delete "$INSTDIR\licenses\opus.txt"
  Delete "$INSTDIR\licenses\libjuice.txt"
  Delete "$INSTDIR\licenses\libsrtp.txt"
  Delete "$INSTDIR\licenses\OpenSSL.txt"
  Delete "$INSTDIR\licenses\usrsctp.txt"
  Delete "$INSTDIR\licenses\mini-remote-files.txt"
  RMDir "$INSTDIR\licenses"
  Delete "$SMPROGRAMS\${LINK}"
  ReadRegDWORD $0 HKCU "${UNINSTALL_KEY}" "DesktopShortcut"
  ${If} $0 == 1
    Delete "$DESKTOP\${LINK}"
  ${EndIf}
  DeleteRegKey HKCU "${UNINSTALL_KEY}"
  Delete "$INSTDIR\uninstall.exe"
  RMDir "$INSTDIR"
SectionEnd
