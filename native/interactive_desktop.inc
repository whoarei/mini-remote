// User processes only. A locked console may still be WTSActive and show
// Default. Require a positive unlock before registering or keeping the tray.
static bool activeSession() {
    return machine::sessionLock(WTS_CURRENT_SESSION) == machine::SessionLock::Unlocked;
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

// Used only for reporting and upgrade checks, never to authorize a desktop.
// An unknown session must not be treated as RDP just because it is not local.
extern "C" int win_session_protocol() {
    DWORD current = 0;
    const DWORD console = WTSGetActiveConsoleSessionId();
    if (!ProcessIdToSessionId(GetCurrentProcessId(), &current) || !current || !console ||
        console == 0xffffffff)
        return -1;
    if (current == console)
        return 0;
    LPWSTR data = nullptr;
    DWORD bytes = 0;
    if (!WTSQuerySessionInformationW(WTS_CURRENT_SERVER_HANDLE, WTS_CURRENT_SESSION,
                                     WTSClientProtocolType, &data, &bytes))
        return -1;
    const bool rdp = data && bytes == sizeof(USHORT) && *reinterpret_cast<USHORT *>(data) == 2;
    WTSFreeMemory(data);
    return rdp ? 2 : -1;
}
