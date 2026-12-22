// User processes only. A locked console may still be WTSActive and show
// Default. Require a positive unlock before registering or keeping the tray.
static bool activeSession() {
    LPWSTR data = nullptr;
    DWORD bytes = 0;
    if (!WTSQuerySessionInformationW(WTS_CURRENT_SERVER_HANDLE, WTS_CURRENT_SESSION,
                                     WTSSessionInfoEx, &data, &bytes))
        return false;
    const auto info = reinterpret_cast<const WTSINFOEXW *>(data);
    const bool active = info && bytes >= sizeof(WTSINFOEXW) && info->Level == 1 &&
                        info->Data.WTSInfoExLevel1.SessionState == WTSActive &&
                        info->Data.WTSInfoExLevel1.SessionFlags == WTS_SESSIONSTATE_UNLOCK;
    WTSFreeMemory(data);
    return active;
}
static bool defaultDesktop() {
    HDESK d = OpenInputDesktop(0, FALSE, DESKTOP_READOBJECTS);
    wchar_t name[128]{};
    DWORD n = 0;
    bool ok = d && GetUserObjectInformationW(d, UOI_NAME, name, sizeof(name), &n) &&
              !_wcsicmp(name, L"Default");
    if (d)
        CloseDesktop(d);
    return ok;
}
extern "C" bool win_desktop_unlocked() {
    return activeSession() && defaultDesktop();
}
