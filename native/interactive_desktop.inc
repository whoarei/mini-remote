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
