// Exercise the native viewer in an isolated, invisible window. All events
// stay inside this process; there is no desktop connection or network traffic.
#include "../native/viewer.cpp"
#include <cassert>

static void key(UINT code, int scan, bool pressed) {
    proc(window, pressed ? WM_KEYDOWN : WM_KEYUP, code, LPARAM(scan) << 16);
}
static void shortcut(UINT code, int scan) {
    key(VK_CONTROL, 29, true);
    key(code, scan, true);
    key(code, scan, false);
    key(VK_CONTROL, 29, false);
}
static void checkNoRemoteInput() {
    Event event{};
    while (viewer_poll(&event) > 0) {
        assert(event.type != 1 && event.type != 2);
    }
}
static void menuSelect(int item, int entry) {
    auto it = std::find_if(tools.begin(), tools.end(), [&](const Tool &t) { return t.id == item; });
    assert(it != tools.end());
    int x = px(it->x + 10), y = px(20);
    dockProc(dock, WM_LBUTTONDOWN, 0, MAKELPARAM(x, y));
    assert(menu == item);
    dockProc(dock, WM_LBUTTONDOWN, 0, MAKELPARAM(px(popupX + 20), px(75 + 36 * entry)));
    assert(!menu);
}
static std::wstring property(HWND hwnd, REFPROPERTYKEY key) {
    ComPtr<IPropertyStore> store;
    assert(SUCCEEDED(SHGetPropertyStoreForWindow(hwnd, IID_PPV_ARGS(&store))));
    PROPVARIANT value{};
    assert(SUCCEEDED(store->GetValue(key, &value)));
    assert(value.vt == VT_LPWSTR);
    std::wstring text(value.pwszVal);
    PropVariantClear(&value);
    return text;
}

static void checkLayout(const RECT &outer, const RECT &expected) {
    assert(SetWindowPos(window, nullptr, outer.left, outer.top, outer.right - outer.left,
                        outer.bottom - outer.top, SWP_FRAMECHANGED | SWP_NOZORDER | SWP_NOACTIVATE));
    RECT client, video, visible;
    assert(GetClientRect(window, &client));
    MapWindowPoints(window, nullptr, reinterpret_cast<POINT *>(&client), 2);
    assert(EqualRect(&client, &expected));
    assert(GetWindowRect(canvas, &video));
    assert(IntersectRect(&visible, &client, &video) && EqualRect(&visible, &video));
}

static BOOL CALLBACK checkMaximized(HMONITOR monitor, HDC, LPRECT, LPARAM) {
    MONITORINFO info{sizeof(info)};
    assert(GetMonitorInfoW(monitor, &info));
    RECT outer = info.rcWork;
    InflateRect(&outer, 8, 8); // The maximized frame extends beyond the work area.
    checkLayout(outer, info.rcWork);
    return TRUE;
}

static void checkMonitorMoves() {
    RECT restored;
    assert(GetWindowRect(window, &restored));
    const auto style = GetWindowLongPtrW(window, GWL_STYLE);
    // Exercise WM_NCCALCSIZE on the first move to each display without showing the viewer.
    SetWindowLongPtrW(window, GWL_STYLE, style | WS_MAXIMIZE);
    assert(EnumDisplayMonitors(nullptr, nullptr, checkMaximized, 0));
    checkMaximized(MonitorFromRect(&restored, MONITOR_DEFAULTTONEAREST), nullptr, nullptr, 0);
    SetWindowLongPtrW(window, GWL_STYLE, style);
    checkLayout(restored, restored);
}

int main() {
    assert(SUCCEEDED(CoInitializeEx(nullptr, COINIT_APARTMENTTHREADED)));
    hidden = true;
    preferences = {800, 520, 0, 0, 2, 0, 2};
    SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    ULONG_PTR token = 0;
    Gdiplus::GdiplusStartupInput init;
    assert(Gdiplus::GdiplusStartup(&token, &init, nullptr) == Gdiplus::Ok);
    RECT room;
    assert(SystemParametersInfoW(SPI_GETWORKAREA, 0, &room, 0));
    preferences.x = room.left + 25;
    preferences.y = room.top + 30;
    assert(createWindow(2, 1) == 0);
    RECT bounds;
    assert(GetWindowRect(window, &bounds));
    assert(bounds.left == preferences.x && bounds.top == preferences.y);
    assert(SetWindowPos(window, nullptr, room.left + 9, room.top + 7, 0, 0,
                        SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE));
    assert(preferences.x == room.left + 9 && preferences.y == room.top + 7);
    checkMonitorMoves();
    wchar_t path[MAX_PATH]{};
    assert(GetFullPathNameW(L"client\\icons\\icon.ico", MAX_PATH, path, nullptr));
    assert(GetFileAttributesW(path) != INVALID_FILE_ATTRIBUTES);
    for (const auto &file : {std::wstring(path), std::wstring(path) + L".missing", std::wstring(path)}) {
        viewer_theme(0x4acdb9, file.c_str());
        proc(window, UpdateTheme, 0, 0);
        assert(property(window, PKEY_AppUserModel_ID) == taskbar::AppId);
        assert(property(window, PKEY_AppUserModel_RelaunchIconResource) == file + L",0");
        assert(property(window, PKEY_AppUserModel_RelaunchCommand).find(L"--worker") == std::wstring::npos);
        assert(accent == 0xff4acdb9 && themeIcon);
    }
    for (DWORD rgb : {0xffbbaa, 0xbbaaff}) {
        viewer_theme(rgb, L"");
        proc(window, UpdateTheme, 0, 0);
        assert(accent == (rgb | 0xff000000) && themeIcon);
        assert(SendMessageW(window, WM_GETICON, ICON_SMALL, 0) == LPARAM(themeIcon));
        assert(SendMessageW(window, WM_GETICON, ICON_BIG, 0) == LPARAM(themeIcon));
        assert(GetClassLongPtrW(window, GCLP_HICON) == ULONG_PTR(themeIcon));
        assert(GetClassLongPtrW(window, GCLP_HICONSM) == ULONG_PTR(themeIcon));
    }
    positionDock();
    assert(!tools.empty() && (tools.front().id == More || tools.front().id == Monitor + 1));
    count = 1;
    dual = false;
    positionDock();
    assert(tools.front().id == Preset && tools.back().id == Disconnect);
    {
        std::wstring endpoint = L"HDMI & 耳机";
        const wchar_t *devices[] = {L"USB", endpoint.c_str()};
        viewer_audio(14, 1, endpoint.c_str(), devices, 2);
    }
    proc(window, UpdateAudio, 0, 0);
    assert(sound.current == L"HDMI & 耳机" && sound.names.size() == 2);
    assert(sound.names.at(sound.selected) == sound.current);
    action(Sound);
    assert(menu == Sound && options() == 5);
    assert(hitDock(popupX + 24, 115) == Mute && hitDock(popupX + 110, 115) == Gain);
    assert(hitDock(popupX + 24, 150) == Follow && hitDock(popupX + 24, 220) == ManualSource);
    dockProc(dock, WM_LBUTTONDOWN, 0, MAKELPARAM(px(popupX + 104), px(115)));
    assert(preferences.volume == 50);
    dockProc(dock, WM_LBUTTONUP, 0, MAKELPARAM(px(popupX + 125), px(115)));
    action(Mute);
    assert(preferences.volume == 0);
    action(Mute);
    assert(preferences.volume == 68);
    action(DefaultSource);
    Event soundEvent{};
    bool requested = false;
    while (viewer_poll(&soundEvent) > 0)
        if (soundEvent.type == 10 && soundEvent.a == -1 && soundEvent.b == 14)
            requested = true;
    assert(requested);
    action(Sound);
    menuSelect(Zoom, 0);
    count = 2;
    dual = true;
    positionDock();
    proc(window, ChangeView, MAKEWPARAM(1920, 1080), MAKELPARAM(1, 2));
    proc(window, UpdateStatus, MAKEWPARAM(1, 30), MAKELPARAM(9, 0));
    assert(zoomPermille == 0 && shownWidth <= 1920);
    menuSelect(Zoom, 1);
    assert(zoomPermille == 1000 && pixelPerfect());
    for (int i = 0; i < 4; i++) {
        menuSelect(Sharpen, i);
        assert(sharpness == i && currentCrop.sharpness == i);
    }
    shortcut('0', 11);
    assert(!zoomPermille && panX == 0 && panY == 0);
    shortcut('1', 2);
    assert(pixelPerfect());
    shortcut(VK_NUMPAD0, 82);
    assert(!zoomPermille);
    shortcut(VK_NUMPAD1, 79);
    assert(pixelPerfect());
    POINT mouse{px(255), top() + px(153)};
    const double u = double(mouse.x - area.left) / (shownWidth - 1);
    const double v = double(mouse.y - area.top) / (shownHeight - 1);
    POINT screen = mouse;
    ClientToScreen(window, &screen);
    key(VK_CONTROL, 29, true);
    proc(window, WM_MOUSEWHEEL, MAKEWPARAM(MK_CONTROL, 240), MAKELPARAM(screen.x, screen.y));
    key(VK_CONTROL, 29, false);
    assert(zoomPermille > 1000);
    assert(std::abs(u * (shownWidth - 1) - (mouse.x - area.left)) <= .51);
    assert(std::abs(v * (shownHeight - 1) - (mouse.y - area.top)) <= .51);
    checkNoRemoteInput();
    proc(window, WM_MOUSEMOVE, 0, MAKELPARAM(mouse.x, mouse.y));
    Event e{};
    assert(viewer_poll(&e) == 1 && e.type == 1);
    assert(std::abs(e.a / 65535. - u) < .001 && std::abs(e.b / 65535. - v) < .001);
    shortcut('C', 46);
    const int expected[][2] = {{29, 1}, {46, 1}, {46, 0}, {29, 0}};
    for (auto pair : expected) {
        assert(viewer_poll(&e) == 1 && e.type == 2 && e.a == pair[0] && e.b == pair[1]);
    }
    action(FitView);
    proc(window, ChangeView, MAKEWPARAM(3840, 1080), MAKELPARAM(0, 2));
    RECT client;
    GetClientRect(viewport, &client);
    assert(shownWidth <= client.right && shownHeight <= client.bottom);
    zoomTo(4000);
    assert(currentCrop.width == 15360 && currentCrop.height == 4320);
    GetClientRect(canvas, &client);
    assert(client.right < 3840 && client.bottom < 2160);
    checkMonitorMoves();
    // The same window stays open, with its old surface and input hidden
    // until the new desktop has sent a frame and confirmed the target.
    proc(window, UpdateDesktop, 0, 0);
    assert(switchingDesktop && !allow && !viewReady);
    assert(!(GetWindowLongW(canvas, GWL_STYLE) & WS_VISIBLE));
    proc(window, UpdateDesktop, 1, 0);
    assert(count == 1 && !dual && !allow);
    proc(window, ChangeView, MAKEWPARAM(1280, 720), MAKELPARAM(1, 2));
    assert(!allow && switchingDesktop);
    proc(window, UpdateStatus, MAKEWPARAM(1, 30), MAKELPARAM(9, 0));
    assert(allow && !switchingDesktop && GetWindowLongW(canvas, GWL_STYLE) & WS_VISIBLE);
    DestroyWindow(window);
    assert(!themeIcon);
    Gdiplus::GdiplusShutdown(token);
    CoUninitialize();
    puts("Viewer: cross-monitor maximize/restore, zoom menu, sharpening, shortcuts, anchored Ctrl+wheel, "
         "input mapping, dual-screen crop passed");
}
