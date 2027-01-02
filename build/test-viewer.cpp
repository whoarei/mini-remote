// Exercise the native viewer in an isolated, invisible window. All events
// stay inside this process; there is no desktop connection or network traffic.
#define NOMINMAX
#include <windows.h>
#define GetClipboardSequenceNumber() 0xf0000042u
#include "../native/viewer.cpp"
#undef GetClipboardSequenceNumber
#include "../native/cursor_capture.hpp"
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
static void checkMouseGate() {
    desktop::MouseGate g;
    assert(!g.move(0, 0, 0, 300));
    assert(!g.move(100, 0, 80, 300));
    assert(!g.move(100, 0, 580, 300));
    assert(!g.move(101, 0, 581, 300));
    assert(!g.move(104, 0, 681, 300));
    assert(!g.move(111, 0, 781, 300));
    assert(!g.move(112, 0, 881, 300));
    assert(g.move(113, 0, 882, 300));
    assert(g.move(111, 0, 9000, 300));
    g.buttons = 2;
    g.leave();
    assert(g.active);
    g.buttons = 0;
    g.leave();
    assert(!g.active && !g.move(12, 12, 9500, -1));
    assert(g.move(12, 12, 9510, 0));
    g.leave();
    for (int i = 0; i <= 5; ++i)
        assert(g.move(i * 8, 0, i * 100, 500) == (i == 5));
}
static void checkTakeover(POINT mouse, POINT screen) {
    auto sendState = [](int mode, unsigned version) {
        proc(window, UpdateControl, WPARAM((uint64_t(version) << 32) | mode), 2);
    };
    const auto pt = MAKELPARAM(mouse.x, mouse.y);
    const auto outside = MAKELPARAM(1, 1);
    Event e{};
    sendState(Busy, 7);
    proc(window, WM_MOUSEMOVE, 0, pt);
    proc(window, WM_LBUTTONDOWN, 0, pt);
    proc(window, WM_LBUTTONUP, 0, pt);
    shortcut('C', 46);
    assert(!viewer_poll(&e));
    sendState(Idle, 7);
    proc(window, WM_LBUTTONDOWN, 0, pt);
    assert(viewer_poll(&e) == 1 && e.type == 13 && e.a == 1 && e.version == 7);
    // Host confirms while the button is still down. No position on release.
    sendState(Owner, 8);
    proc(window, WM_LBUTTONUP, 0, pt);
    assert(!viewer_poll(&e) && mouseGate.active);
    proc(window, WM_MOUSEMOVE, 0, pt);
    assert(!viewer_poll(&e));
    proc(window, WM_MOUSEMOVE, 0, MAKELPARAM(mouse.x + px(2), mouse.y));
    assert(viewer_poll(&e) == 1 && e.type == 1 && !e.c && e.version == 8);
    proc(window, WM_MOUSELEAVE, 0, 0);
    proc(window, WM_MOUSEMOVE, 0, pt);
    proc(window, WM_MOUSEWHEEL, MAKEWPARAM(0, 120), MAKELPARAM(screen.x, screen.y));
    assert(!viewer_poll(&e) && !mouseGate.active);
    proc(window, WM_RBUTTONDOWN, 0, pt);
    assert(viewer_poll(&e) == 1 && e.c == 3 && e.d && mouseGate.active);
    proc(window, WM_MOUSEMOVE, 0, outside);
    assert(mouseGate.active);
    proc(window, WM_RBUTTONUP, 0, outside);
    assert(viewer_poll(&e) == 1 && e.type == 4 && !mouseGate.active);
    assert(!viewer_poll(&e));
    sendState(Free, 9);
    proc(window, WM_LBUTTONDOWN, 0, pt);
    proc(window, WM_LBUTTONUP, 0, pt);
    proc(window, WM_MOUSELEAVE, 0, 0);
    sendState(Owner, 10);
    assert(!mouseGate.active && viewer_poll(&e) == 1 && e.type == 13);
    action(InputMenu);
    assert(hitDock(popupX + 32, 75) == ControlAction);
    assert(hitDock(popupX + 32, 75 + optionHeight()) == ClipboardPull);
    assert(hitDock(popupX + 32, 75 + 2 * optionHeight()) == ClipboardPaste);
    action(MouseDelay);
    assert(!menu && preferences.mouseDelay == 0);
    checkNoRemoteInput();
    proc(window, ClipboardMode, 2, 0);
    const wchar_t list[] = L"C:\\demo\\报告.pdf\0C:\\demo\\2.bin\0";
    HGLOBAL data = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, sizeof(DROPFILES) + sizeof(list));
    auto drop = static_cast<DROPFILES *>(GlobalLock(data));
    drop->pFiles = sizeof(DROPFILES);
    drop->fWide = TRUE;
    drop->pt = mouse;
    memcpy(drop + 1, list, sizeof(list));
    GlobalUnlock(data);
    proc(window, WM_DROPFILES, WPARAM(data), 0);
    assert(viewer_poll(&e) == 1 && e.type == 18 && e.b == selected && e.version == 10);
    int mappedX, mappedY;
    assert(dropPoint(mouse, mappedX, mappedY) && e.c == mappedX && e.d == mappedY);
    assert(!dropPoint({1,1}, mappedX, mappedY));
    wchar_t files[200]{};
    assert(viewer_drop(e.a, files, 200) == std::size(list) && memcmp(files, list, sizeof(list)) == 0);
    assert(!viewer_drop(e.a, files, 200));
    pendingFiles = {L"正在接收", L"速度", 40, true, false};
    proc(window, UpdateFiles, 0, 0);
    RECT card;
    GetClientRect(filePanel, &card);
    assert(card.right > px(200) && filesShown.percent == 40);
    filesProc(filePanel, WM_LBUTTONDOWN, 0, MAKELPARAM(card.right - px(28), px(21)));
    assert(viewer_poll(&e) == 1 && e.type == 19 && !viewer_poll(&e));
    dismissFiles();
    // Releasing a captured left drag outside the viewer preserves the
    // physical drop point. Neither legacy peers nor ordinary clicks do this.
    POINT released{-48, 106};
    auto offscreen = MAKELPARAM(released.x, released.y);
    ClientToScreen(window, &released);
    for (unsigned mode : {2, 3}) {
        proc(window, ClipboardMode, mode, 0);
        proc(window, WM_LBUTTONDOWN, 0, pt);
        assert(viewer_poll(&e) == 1 && e.type == 1 && e.c == 1 && e.d);
        proc(window, WM_LBUTTONUP, 0, offscreen);
        assert(viewer_poll(&e) == 1 && !mouseGate.buttons && !dragCandidate);
        if (mode == 3)
            assert(e.type == 20 && e.c == released.x && e.d == released.y && e.version == 10);
        else
            assert(e.type == 4);
        assert(!viewer_poll(&e));
    }
    proc(window, WM_LBUTTONDOWN, 0, pt);
    proc(window, WM_LBUTTONUP, 0, pt);
    assert(viewer_poll(&e) == 1 && e.type == 1 && e.d);
    assert(viewer_poll(&e) == 1 && e.type == 1 && !e.d);
    assert(!viewer_poll(&e));
    for (int paste : {0, 1}) {
        shortcut(paste ? 'V' : 'C', 46 + paste);
        assert(viewer_poll(&e) == 1 && e.type == 17 && e.a == paste + 2 && e.b == selected && e.version == 10);
        assert(uint32_t(e.d) == 0xf0000042u);
        assert(!viewer_poll(&e));
        action(InputMenu);
        action(paste ? ClipboardPaste : ClipboardPull);
        assert(viewer_poll(&e) == 1 && e.type == 4);
        assert(viewer_poll(&e) == 1 && e.type == 4);
        assert(viewer_poll(&e) == 1 && e.type == 17 && e.a == paste);
        assert(uint32_t(e.d) == 0xf0000042u);
        assert(!viewer_poll(&e) && !menu);
    }
    sendState(Busy, 11);
    shortcut('V', 47);
    assert(!viewer_poll(&e));
    sendState(Owner, 12);
    key(VK_CONTROL, 29, true);
    key('A', 30, true);
    key('A', 30, false);
    key('C', 46, true);
    key('C', 46, true);
    key('C', 46, false);
    key(VK_CONTROL, 29, false);
    for (int scan : {29, 30, -30, -29})
        assert(viewer_poll(&e) == 1 && e.type == 2 && e.a == abs(scan) && e.b == (scan > 0));
    assert(viewer_poll(&e) == 1 && e.type == 17 && e.a == 2);
    assert(!viewer_poll(&e));
    proc(window, ClipboardMode, 0, 0);
    shortcut('V', 47);
    for (int scan : {29, 47, -47, -29})
        assert(viewer_poll(&e) == 1 && e.type == 2 && e.a == abs(scan) && e.b == (scan > 0));
    proc(window, ClipboardMode, 1, 0);
    key(VK_CONTROL, 29, true);
    key('C', 46, true);
    key('C', 46, false);
    proc(window, WM_MOUSEWHEEL, MAKEWPARAM(MK_CONTROL, 60), MAKELPARAM(screen.x, screen.y));
    key(VK_CONTROL, 29, false);
    for (int scan : {29, 46, -46, -29})
        assert(viewer_poll(&e) == 1 && e.type == 2 && e.a == abs(scan) && e.b == (scan > 0));
    checkNoRemoteInput();
}
static void menuSelect(int option) {
    if (!settingsPanel()) {
        auto it = std::find_if(tools.begin(), tools.end(), [](const Tool &t) { return t.id == Preset; });
        assert(it != tools.end());
        int x = px(it->x + 10), y = px(20);
        dockProc(dock, WM_LBUTTONDOWN, 0, MAKELPARAM(x, y));
    }
    assert(settingsPanel());
    int x = -1, y = -1;
    visitSettings([&](const Choice &c) {
        if (c.id == option) {
            assert(c.enabled);
            x = c.x + c.width / 2;
            y = c.y + c.height / 2;
        }
    });
    assert(x >= 0 && y >= 0 && hitDock(x, y) == option);
    dockProc(dock, WM_LBUTTONDOWN, 0, MAKELPARAM(px(x), px(y)));
    assert(settingsPanel());
}
// All physical inputs use proc(), including the Win32 repeat bit. Ignore
// layout notifications, but never discard a key, mouse or clipboard action.
static void checkKeyboard() {
    BYTE state[256]{};
    assert(SetKeyboardState(state));
    auto tap = [](int vk, int scan) {
        key(vk, scan, true);
        key(vk, scan, false);
    };
    auto repeat = [](int vk, int scan) {
        proc(window, WM_KEYDOWN, vk, (LPARAM(scan) << 16) | (1 << 30));
    };
    auto status = [](int id, unsigned epoch) {
        proc(window, UpdateStatus, MAKEWPARAM(id, 30) | (WPARAM(epoch) << 32), 0);
    };
    auto owner = [](int mode, unsigned version) {
        proc(window, UpdateControl, (WPARAM(version) << 32) | mode, 2);
    };
    auto expect = [](std::initializer_list<int> keys) {
        std::vector<int> actual;
        Event e{};
        while (viewer_poll(&e) > 0) {
            if (e.type == 2) {
                assert(e.epoch == inputEpoch && e.version == inputVersion);
                actual.push_back(e.b ? e.a : -e.a);
            } else {
                assert(e.type == 4 || e.type == 8 || e.type == 9);
            }
        }
        assert(actual == std::vector<int>(keys));
    };
    owner(Owner, 40);
    status(1, 81);
    proc(window, ClipboardMode, 0, 0);
    zoomTo(0);
    expect({});
    assert(allow && !mouseGate.active && !needsTargetClick);
    tap('A', 30);
    expect({30, -30});
    key(VK_SHIFT, 42, true);
    key(VK_CONTROL, 29, true);
    key(VK_SHIFT, 42, false);
    key(VK_CONTROL, 29, false);
    expect({42, 29, -42, -29});
    key(VK_F11, 87, true);
    repeat(VK_F11, 87);
    key(VK_F11, 87, false);
    assert(full && !IsWindowVisible(window));
    tap(VK_ESCAPE, 1);
    shortcut(VK_F11, 87);
    assert(full);
    expect({1, -1, 29, 87, -87, -29});
    tap(VK_F11, 87);
    assert(!full && !IsWindowVisible(window));
    for (int id : {Sound, InputMenu, Preset}) {
        action(id);
        key(VK_CONTROL, 29, true);
        key(VK_ESCAPE, 1, true);
        repeat(VK_ESCAPE, 1);
        key(VK_ESCAPE, 1, false);
        assert(!menu);
        tap('S', 31);
        key(VK_CONTROL, 29, false);
        expect({});
    }

    key(VK_CONTROL, 29, true);
    key(VK_CONTROL, 0x11d, true);
    key(VK_CONTROL, 29, false);
    tap('S', 31);
    key(VK_CONTROL, 0x11d, false);
    expect({29, 0x11d, -29, 31, -31, -0x11d});
    key(VK_CONTROL, 29, true);
    tap('1', 2);
    tap('S', 31);
    key(VK_CONTROL, 29, false);
    assert(zoomPermille == 1000);
    expect({29, 31, -31, -29});
    key(VK_CONTROL, 29, true);
    key(VK_SHIFT, 42, true);
    tap('0', 11);
    key(VK_SHIFT, 42, false);
    key(VK_CONTROL, 29, false);
    assert(zoomPermille == 1000);
    expect({29, 42, 11, -11, -42, -29});

    assert(preferences.zoomShortcuts);
    menuSelect(ZoomShortcuts);
    action(Preset);
    assert(!preferences.zoomShortcuts);
    shortcut('0', 11);
    shortcut('1', 2);
    expect({29, 11, -11, -29, 29, 2, -2, -29});
    POINT point{px(142), top() + px(106)};
    auto at = MAKELPARAM(point.x, point.y);
    ClientToScreen(window, &point);
    auto wheel = [&](int delta) {
        proc(window, WM_MOUSEWHEEL, MAKEWPARAM(MK_CONTROL, delta), MAKELPARAM(point.x, point.y));
    };
    assert(!mouseGate.active);
    key(VK_CONTROL, 29, true);
    wheel(120);
    key(VK_CONTROL, 29, false);
    expect({});
    mouseGate.active = true;
    key(VK_CONTROL, 29, true);
    wheel(120);
    key(VK_CONTROL, 29, false);
    Event e{};
    assert(viewer_poll(&e) == 1 && e.type == 2 && e.a == 29 && e.b);
    assert(viewer_poll(&e) == 1 && e.type == 1 && e.c == 4 && e.d);
    expect({-29});
    menuSelect(ResetDisplay);
    action(Preset);
    assert(preferences.zoomShortcuts && zoomPermille == 0);
    key(VK_CONTROL, 29, true);
    wheel(120);
    tap('S', 31);
    key(VK_CONTROL, 29, false);
    assert(zoomPermille);
    expect({29, 31, -31, -29});

    proc(window, ClipboardMode, 3, 0);
    key(VK_CONTROL, 29, true);
    key('X', 45, true);
    repeat('X', 45);
    key('X', 45, false);
    key(VK_CONTROL, 29, false);
    assert(viewer_poll(&e) == 1 && e.type == 2 && e.a == 29 && e.b && !e.c);
    assert(viewer_poll(&e) == 1 && e.type == 2 && e.a == 45 && e.b && e.c == 1);
    assert(uint32_t(e.d) == 0xf0000042u && e.epoch == 81 && e.version == 40);
    assert(viewer_poll(&e) == 1 && e.type == 2 && e.a == 45 && e.b && !e.c);
    expect({-45, -29});
    // The physical key order is preserved while the X press carries
    // the clipboard sequence even when A has not yet been released.
    key(VK_CONTROL, 29, true);
    key('A', 30, true);
    key('X', 45, true);
    key('A', 30, false);
    key('X', 45, false);
    key(VK_CONTROL, 29, false);
    for (int scan : {29, 30, 45, -30, -45, -29}) {
        assert(viewer_poll(&e) == 1 && e.type == 2 && e.a == abs(scan) && e.b == (scan > 0));
        assert(e.c == (scan == 45));
    }
    proc(window, PasteSource, 3, 1);
    assert(std::wstring(pasteLabel()).find(L"待选") != std::wstring::npos);
    action(InputMenu);
    assert(optionId(5) == RetrieveFiles);
    action(RetrieveFiles);
    assert(viewer_poll(&e) == 1 && e.type == 4);
    assert(viewer_poll(&e) == 1 && e.type == 4);
    assert(viewer_poll(&e) == 1 && e.type == 17 && e.a == 5);
    proc(window, PasteSource, 1, 0);
    key(VK_CONTROL, 29, true);
    key(VK_SHIFT, 42, true);
    tap('X', 45);
    key(VK_SHIFT, 42, false);
    key(VK_CONTROL, 29, false);
    for (int scan : {29, 42, 45, -45, -42, -29})
        assert(viewer_poll(&e) == 1 && e.type == 2 && !e.c && e.a == abs(scan) && e.b == (scan > 0));
    key(VK_CONTROL, 29, true);
    tap('C', 46);
    assert(viewer_poll(&e) == 1 && e.type == 17 && e.a == 2);
    proc(window, WM_LBUTTONDOWN, 0, at);
    proc(window, WM_LBUTTONUP, 0, at);
    key(VK_CONTROL, 29, false);
    assert(viewer_poll(&e) == 1 && e.type == 2 && e.a == 29 && e.b);
    assert(viewer_poll(&e) == 1 && e.type == 1 && e.c == 1 && e.d);
    assert(viewer_poll(&e) == 1 && e.type == 1 && e.c == 1 && !e.d);
    expect({-29});
    proc(window, WM_LBUTTONDOWN, 0, at);
    proc(window, WM_MOUSEMOVE, 0, MAKELPARAM(px(180), top() + px(140)));
    tap(VK_ESCAPE, 1);
    proc(window, WM_LBUTTONUP, 0, at);
    assert(!mouseGate.buttons && !dragCandidate);
    assert(viewer_poll(&e) == 1 && e.type == 1 && e.d);
    assert(viewer_poll(&e) == 1 && e.type == 1 && !e.c);
    assert(viewer_poll(&e) == 1 && e.type == 2 && e.a == 1 && e.b);
    assert(viewer_poll(&e) == 1 && e.type == 2 && e.a == 1 && !e.b);
    assert(viewer_poll(&e) == 1 && e.type == 4);
    expect({});

    // Changing quality is not a target change. Movement and wheel events
    // alone must never authorize a newly selected target.
    proc(window, ChangeView, MAKEWPARAM(1280, 720), MAKELPARAM(1, 1));
    status(1, 82);
    tap('A', 30);
    expect({30, -30});
    proc(window, ChangeView, MAKEWPARAM(1280, 720), MAKELPARAM(2, 1));
    status(2, 83);
    assert(needsTargetClick);
    tap('A', 30);
    shortcut('V', 47);
    expect({});
    mouseGate.active = true;
    proc(window, WM_MOUSEWHEEL, MAKEWPARAM(0, 120), MAKELPARAM(point.x, point.y));
    assert(viewer_poll(&e) == 1 && e.type == 1 && e.c == 4 && needsTargetClick);
    proc(window, WM_LBUTTONDOWN, 0, at);
    proc(window, WM_LBUTTONUP, 0, at);
    assert(viewer_poll(&e) == 1 && e.type == 1 && e.d);
    assert(viewer_poll(&e) == 1 && e.type == 1 && !e.d);
    assert(!needsTargetClick);
    tap('A', 30);
    expect({30, -30});

    owner(Busy, 41);
    key('A', 30, true);
    owner(Owner, 42);
    repeat('A', 30);
    key('A', 30, false);
    expect({});
    key(VK_SHIFT, 42, true);
    proc(window, WM_KILLFOCUS, 0, 0);
    repeat(VK_SHIFT, 42);
    key(VK_SHIFT, 42, false);
    assert(viewer_poll(&e) == 1 && e.type == 2 && e.b && e.a == 42);
    assert(viewer_poll(&e) == 1 && e.type == 4);
    expect({});

    proc(window, ClipboardMode, 0, 0);
    action(InputMenu);
    assert(!optionId(1) && !optionId(2));
    int id = hitDock(popupX + 32, 62 + 3 * optionHeight() + 8);
    assert(id == RemotePaste);
    action(id);
    assert(viewer_poll(&e) == 1 && e.type == 4);
    assert(viewer_poll(&e) == 1 && e.type == 4);
    assert(viewer_poll(&e) == 1 && e.type == 17 && e.a == 4 && e.b == 2 && e.version == 42 && e.epoch == 83);
    assert(running && !menu);
    action(InputMenu);
    id = hitDock(popupX + 32, 62 + 4 * optionHeight() + 8);
    assert(id == RemoteAltF4);
    action(id);
    assert(viewer_poll(&e) == 1 && e.type == 4);
    assert(viewer_poll(&e) == 1 && e.type == 4);
    assert(viewer_poll(&e) == 1 && e.type == 22 && e.b == 2 && e.version == 42 && e.epoch == 83);
    assert(running && !menu);
    for (int mode : {Busy, Paused, Watch}) {
        owner(mode, 43);
        action(RemotePaste);
        action(RemoteAltF4);
        shortcut('S', 31);
        shortcut(VK_F11, 87);
        assert(!full);
        expect({});
    }
    owner(Owner, 44);
    key(VK_MENU, 56, true);
    expect({});
    proc(window, WM_SYSKEYDOWN, VK_F4, (62 << 16) | (1 << 29));
    assert(!running && events.empty());
}
static void checkPanelBounds() {
    RECT client{}, bounds{};
    GetClientRect(window, &client);
    GetWindowRect(dock, &bounds);
    MapWindowPoints(nullptr, window, reinterpret_cast<POINT *>(&bounds), 2);
    assert(bounds.left >= 0 && bounds.right <= client.right && bounds.bottom <= client.bottom);
    const int width = dip(bounds.right - bounds.left);
    assert(abs(2 * (tools.front().x - 8) + barWidth - width) <= 1);
    assert(abs(2 * popupX + popupWidth() - width) <= 1);
    HRGN region = CreateRectRgn(0, 0, 0, 0);
    assert(GetWindowRgn(dock, region) != ERROR);
    for (auto &t : tools) {
        assert(PtInRegion(region, px(t.x + t.width / 2), px(25)));
        assert(hitDock(t.x + t.width / 2, 25) == t.id);
    }
    visitSettings([&](const Choice &c) {
        const int x = c.x + c.width / 2, y = c.y + c.height / 2;
        assert(PtInRegion(region, px(x), px(y)));
        assert(hitDock(x, y) == (c.enabled ? c.id : 0));
    });
    DeleteObject(region);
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

static void checkCursorClipping() {
    // A transparent window lets us sample both the STATIC canvas and its surrounding margins.
    HWND frame =
        CreateWindowExW(WS_EX_LAYERED | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW, L"MiniViewport", L"",
                        WS_POPUP, 0, 0, 64, 64, nullptr, nullptr, GetModuleHandleW(nullptr), nullptr);
    assert(frame && SetLayeredWindowAttributes(frame, 0, 0, LWA_ALPHA));
    HWND video = CreateWindowW(L"STATIC", L"", WS_CHILD | WS_VISIBLE | WS_DISABLED, 16, 16, 32, 32, frame,
                               nullptr, nullptr, nullptr);
    assert(video);
    ShowWindow(frame, SW_SHOWNOACTIVATE);
    UpdateWindow(frame);
    HDC dc = GetDC(frame);
    assert(dc && PatBlt(dc, 0, 0, 64, 64, BLACKNESS));
    viewer_cursor_state::Pointer pointer;
    std::vector<BYTE> white(16 * 16 * 4, 255);
    pointer.load(32512, 16, 16, 8, 8, white.data());
    assert(pointer.owned);
    for (int x : {0, 31}) {
        for (int y : {0, 31}) {
            pointer.draw(video, x, y);
            assert(GetPixel(dc, 16 + x, 16 + y) == RGB(255, 255, 255));
            assert(GetPixel(dc, x == 0 ? 15 : 48, 16 + y) == RGB(0, 0, 0));
            assert(GetPixel(dc, 16 + x, y == 0 ? 15 : 48) == RGB(0, 0, 0));
        }
    }
    ReleaseDC(frame, dc);
    DestroyWindow(frame);
}

static void checkCursorShapes() {
    auto saved = area;
    int oldView = view, oldSelected = selected;
    bool oldAllow = allow;
    area = {10, 20, 410, 220};
    RECT bounds{0, 15, 420, 200};
    allow = true;
    view = 0;
    selected = 2;
    assert(pointerInView({210, 50}, bounds, 2));
    assert(!pointerInView({209, 50}, bounds, 2));
    assert(!pointerInView({209, 50}, bounds, 1));
    assert(!pointerInView({410, 50}, bounds, 2));
    assert(!pointerInView({250, 210}, bounds, 2));
    assert(!pointerInView({250, 17}, bounds, 2));
    allow = false;
    assert(!pointerInView({250, 50}, bounds, 2));
    allow = true;
    view = selected = 1;
    const POINT inside{250, 50};
    const auto arrow = LoadCursorW(nullptr, MAKEINTRESOURCEW(32512));
    assert(arrow);
    for (int id : {32512, 32513, 32514, 32515, 32516, 32642, 32643, 32644, 32645, 32646, 32648, 32649,
                   32650, 32651}) {
        viewer_shape(1, id, 0, 0, 0, 0, nullptr);
        auto cursor = viewer_cursor_state::snapshot();
        auto entry = cursor_capture::standard(cursor->handle);
        assert(cursor->handle && entry && entry->id == id);
        assert(localPointer(inside, bounds, *cursor) == cursor->handle);
        assert(!cursor->owned);
    }
    std::vector<BYTE> pixels(32 * 32 * 4);
    // A hidden shape or a transparent bitmap suppresses only the remote echo.
    for (bool bitmap : {false, true}) {
        if (bitmap)
            viewer_shape(1, 32512, 32, 32, 0, 0, pixels.data());
        else
            viewer_shape(1, 0, 0, 0, 0, 0, nullptr);
        auto cursor = viewer_cursor_state::snapshot();
        assert(!cursor->handle);
        assert(localPointer(inside, bounds, *cursor) == arrow);
    }
    view = 0;
    selected = 2;
    pixels[0] = 255;
    pixels[3] = 128;
    pixels[6] = pixels[7] = 255;
    auto before = GetGuiResources(GetCurrentProcess(), GR_GDIOBJECTS);
    for (int i = 0; i < 64; ++i) {
        viewer_shape(2, 32512, 32, 32, 11, 17, pixels.data());
        auto cursor = viewer_cursor_state::snapshot();
        assert(cursor->owned && cursor->screen == 2 && cursor->x == 11 && cursor->y == 17);
        assert(localPointer(inside, bounds, *cursor) == cursor->handle);
        assert(localPointer({150, 50}, bounds, *cursor) == arrow);
        BYTE image[4 + 128 * 128 * 4]{};
        assert(cursor_capture::raster(cursor->handle, image) == 4 + 32 * 32 * 4);
        assert(image[0] == 32 && image[1] == 32 && image[2] == 11 && image[3] == 17);
        assert(image[4] >= 253 && image[5] == 0 && image[6] == 0 && abs(image[7] - 128) <= 1);
        assert(image[8] == 0 && image[10] == 255 && image[11] == 255 && image[15] == 0);
    }
    viewer_shape(0, 32512, 0, 0, 0, 0, nullptr);
    assert(GetGuiResources(GetCurrentProcess(), GR_GDIOBJECTS) <= before + 2);
    area = saved;
    view = oldView;
    selected = oldSelected;
    allow = oldAllow;
}

int main() {
    checkMouseGate();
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
    checkCursorShapes();
    checkCursorClipping();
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
    SetWindowPos(window, nullptr, 0, 0, px(960), px(520), SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
    assert(tools.size() == 7 && tools[1].id == InputMenu && tools[2].id == Sound);
    menuSelect(FitView);
    assert(sideBySide && popupWidth() > barWidth);
    checkPanelBounds();
    count = 2;
    dual = true;
    positionDock();
    proc(window, ChangeView, MAKEWPARAM(1920, 1080), MAKELPARAM(1, 2));
    proc(window, UpdateStatus, MAKEWPARAM(1, 30), MAKELPARAM(9, 0));
    assert(zoomPermille == 0 && shownWidth <= 1920);
    assert(settingsPanel());
    key(VK_TAB, 15, true);
    key(VK_TAB, 15, false);
    shortcut('C', 46);
    key('A', 30, true);
    key(VK_ESCAPE, 1, true);
    assert(!menu);
    key(VK_ESCAPE, 1, false);
    key('A', 30, false);
    checkNoRemoteInput();
    action(Preset);
    auto available = [](int id) {
        bool enabled = false;
        visitSettings([&](const Choice &c) {
            if (c.id == id) {
                enabled = c.enabled;
                assert(hitDock(c.x + c.width / 2, c.y + 16) == (enabled ? id : 0));
            }
        });
        return enabled;
    };
    viewer_video_modes(false, false);
    assert(!available(Original) && !available(Fps60));
    viewer_video_modes(true, false);
    assert(available(Original) && !available(Fps15) && available(Fps60));
    viewer_video_modes(true, true);
    assert(available(Fps15));
    menuSelect(FullHD);
    menuSelect(Fps15);
    menuSelect(Profile);
    assert(preferences.nativeVideo == 0 && preferences.frameRate == 15 && preferences.quality == 0);
    menuSelect(Fps60);
    assert(preferences.quality == 0 && preferences.frameRate == 60);
    menuSelect(SharpLevel + 3);
    menuSelect(Larger);
    assert(zoomPermille && sharpness == 3 && preferences.quality == 0);
    menuSelect(ResetVideo);
    assert(preferences.quality == 4 && preferences.frameRate == 60 && preferences.nativeVideo == 1);
    assert(zoomPermille && sharpness == 3);
    Event opt{};
    int changed=0;
    while (viewer_poll(&opt) > 0) {
        if (opt.type == 12) {
            ++changed;
            assert(opt.b == 15 || opt.b == 60);
        }
    }
    assert(changed == 5);
    proc(window, ChangeView, MAKEWPARAM(3840, 2160),
         MAKELPARAM(1, 3) | (LPARAM(60) << 32) | (LPARAM(60) << 40));
    assert(menu == Preset && layoutWidth == 3840 && layoutHeight == 2160 && preferences.quality == 4);
    assert(targetMbps == 60 && targetFps == 60);
    proc(window, ChangeView, MAKEWPARAM(3840, 1080), MAKELPARAM(0, 2));
    assert(!available(Fps60) && !available(Original) && available(Fps30));
    RECT savedWindow{};
    GetWindowRect(window, &savedWindow);
    SetWindowPos(window, nullptr, 0, 0, px(552), px(310), SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
    positionDock();
    assert(!sideBySide && shortPanel && available(VideoTab) && !available(Larger));
    checkPanelBounds();
    {
        const int oldCount = chrome::count, oldMode = inputMode;
        chrome::count = 1;
        inputMode = Owner;
        proc(window, UpdateVirtual, MAKEWPARAM(1920, 1080), (LPARAM(4) << 32) | 60);
        assert(available(VideoTab) && available(VirtualTab) && available(DisplayTab));
        menuSelect(VirtualTab);
        assert(available(Mode1080) && !available(Larger) && !available(FullHD));
        checkPanelBounds();
        assert(!available(DestroyVirtual));
        proc(window, UpdateVirtual, MAKEWPARAM(1920, 1080), (LPARAM(4) << 32) | MAKELPARAM(60, 8|32|128|1024));
        assert(!available(DestroyVirtual) && !available(KeepVirtual));
        proc(window, UpdateStatus, MAKEWPARAM(1, 30), MAKELPARAM(9, 0));
        assert(available(DestroyVirtual) && available(KeepVirtual) && available(Mode1080));
        checkPanelBounds();
        menuSelect(DisplayTab);
        assert(available(Larger) && !available(Mode1080));
        menuSelect(VideoTab);
        proc(window, UpdateVirtual, 0, 0);
        chrome::count = oldCount;
        inputMode = oldMode;
        positionDock();
    }
    menuSelect(DisplayTab);
    checkPanelBounds();
    assert(available(Larger) && !available(ResetVideo));
    menuSelect(ResetDisplay);
    assert(zoomPermille == 0 && sharpness == 2);
    menuSelect(VideoTab);
    assert(available(ResetVideo) && !available(ResetDisplay));
    const int savedDpi = dpi;
    for (int scale : {96, 120, 144, 192}) {
        dpi = scale;
        for (int width : {552, 799, 800, 1080}) {
            SetWindowPos(window, nullptr, 0, 0, px(width), px(310),
                         SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
            positionDock();
            assert(barWidth <= width);
            assert(sideBySide == (width >= 800) && shortPanel);
            checkPanelBounds();
        }
    }
    dpi = savedDpi;
    SetWindowPos(window, nullptr, 0, 0, savedWindow.right - savedWindow.left,
                 savedWindow.bottom - savedWindow.top, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
    proc(window, ChangeView, MAKEWPARAM(1920,1080), MAKELPARAM(1,2));
    proc(window, UpdateStatus, MAKEWPARAM(1,60), MAKELPARAM(9,0));
    assert(sideBySide && !available(DisplayTab) && available(ResetDisplay) && available(ResetVideo));
    checkPanelBounds();
    {
        const int oldCount = chrome::count, oldMode = inputMode;
        const auto oldVersion = inputVersion;
        chrome::count = 1;
        inputMode = Owner;
        inputVersion = 19;
        assert(!available(VirtualTab));
        proc(window, UpdateVirtual, MAKEWPARAM(1920,1080), (LPARAM(5)<<32)|60);
        assert(available(VirtualTab) && available(ResetVideo));
        menuSelect(VirtualTab);
        assert(available(Mode720) && available(Mode1080) && available(Mode4K));
        assert(!available(ApplyMode) && available(Larger) && !available(FullHD));
        checkPanelBounds();
        menuSelect(Mode4K);
        assert(virtualPanel.rate == 30 && !available(Rate60));
        menuSelect(Mode1080);
        menuSelect(RatioLock);
        menuSelect(WidthEdit);
        for (auto digit : std::wstring(L"2560")) {
            key(digit, 2, true);
            key(digit, 2, false);
        }
        assert(virtualPanel.x == 2560 && virtualPanel.y == 1440);
        menuSelect(ApplyMode);
        bool sent = false;
        while (viewer_poll(&opt) > 0) {
            assert(opt.type != 2);
            if (opt.type == 15) {
                assert(opt.a == 2560 && opt.b == 1440 && opt.c == 30 && opt.d == 5 && opt.version == 19);
                sent = true;
            }
        }
        assert(sent);
        proc(window, UpdateVirtual, MAKEWPARAM(2560,1440), (LPARAM(7)<<32)|MAKELPARAM(30,1));
        assert(available(KeepMode) && available(RestoreMode) && !available(Mode4K));
        checkPanelBounds();
        action(RestoreMode);
        bool restored = false;
        while (viewer_poll(&opt) > 0)
            restored |= opt.type == 16 && !opt.a && opt.d == 7 && opt.version == 19;
        assert(restored);
        auto confirm = [&](int epoch) {
            proc(window, UpdateVirtual, MAKEWPARAM(2560, 1440),
                 (LPARAM(epoch) << 32) | MAKELPARAM(30, 1));
            assert(available(KeepMode) && available(RestoreMode));
        };
        auto decision = [&](int epoch, bool keep) {
            int n = 0;
            while (viewer_poll(&opt) > 0) {
                assert(opt.type != 2);
                if (opt.type == 16) {
                    assert(opt.a == int(keep) && opt.d == epoch && opt.version == 19);
                    ++n;
                }
            }
            assert(n == 1 && !menu && !virtualPanel.deadline);
        };
        confirm(8);
        const auto deadline = virtualPanel.deadline = GetTickCount64() + 5000;
        confirm(9);
        assert(virtualPanel.deadline == deadline);
        action(KeepMode);
        decision(9, true);
        confirm(10);
        virtualPanel.deadline = GetTickCount64() - 1;
        action(KeepMode);
        decision(10, false);
        confirm(11);
        key(VK_ESCAPE, 1, true);
        key(VK_ESCAPE, 1, false);
        decision(11, false);
        confirm(12);
        virtualPanel.deadline = GetTickCount64() - 1;
        timer();
        decision(12, false);
        auto lifecycle = [&](int flags, int screens) {
            chrome::count = screens;
            proc(window, UpdateVirtual, (flags & 8) ? MAKEWPARAM(1920, 1080) : 0,
                 (LPARAM(13) << 32) | MAKELPARAM(60, flags));
            menuSelect(VirtualTab);
            checkPanelBounds();
        };
        auto checkAction = [&](int expected, int slot = 1) {
            int n = 0;
            while (viewer_poll(&opt) > 0) {
                assert(opt.type != 2);
                if (opt.type == 21) {
                    assert(opt.a == expected && opt.b == slot && opt.d == 13 && opt.version == 19);
                    ++n;
                }
            }
            assert(n == (expected ? 1 : 0));
        };
        lifecycle(4, 1);
        assert(!available(CreateVirtual) && !available(Mode1080));
        assert(available(DriverOpen) && available(DriverCheck) && available(DriverCopy));
        menuSelect(DriverGuide);
        assert(virtualPanel.guide);
        menuSelect(DriverOpen);
        checkAction(7,0);
        proc(window,DriverResult,12,1);
        assert(!virtualPanel.driverNote);
        proc(window,DriverResult,13,1);
        assert(virtualPanel.driverNote == 1 && !virtualPanel.guide);
        menuSelect(DriverCopy);
        checkAction(9,0);
        menuSelect(DriverCheck);
        checkAction(8,0);
        lifecycle(4 | 1024, 1);
        assert(!available(DriverOpen));
        assert(available(CreateVirtual) && !available(Mode1080));
        menuSelect(CreateVirtual);
        checkAction(1,0);
        lifecycle(12 | (2<<5) | (7<<7) | (2<<11), 4);
        assert(available(SlotOne) && available(SlotTwo) && available(SlotThree) && !available(CreateVirtual));
        menuSelect(SlotThree);
        checkAction(6,3);
        proc(window, UpdateVirtual, MAKEWPARAM(1280, 720),
             (LPARAM(14)<<32) | MAKELPARAM(30, 1 | 12 | (3<<5) | (7<<7) | (3<<11)));
        assert(available(KeepMode) && available(RestoreMode) && virtualPanel.activePage());
        action(KeepMode);
        decision(14, true);
        lifecycle(12 | (3<<5) | (5<<7) | (2<<11) | 1024, 3);
        assert(!available(SlotTwo) && available(CreateVirtual));
        menuSelect(CreateVirtual);
        checkAction(1,0);
        lifecycle(12 | 32 | 128 | 1024, 2);
        menuSelect(KeepVirtual);
        checkAction(2);
        lifecycle(12 | 16 | 32 | 128 | 1024, 2);
        menuSelect(AutoDestroyVirtual);
        checkAction(3);
        menuSelect(DestroyVirtual);
        checkPanelBounds();
        menuSelect(CancelDestroy);
        checkAction(0);
        menuSelect(DestroyVirtual);
        menuSelect(ConfirmDestroy);
        checkAction(4);
        lifecycle(8 | 32 | 128 | 1024, 1);
        menuSelect(DestroyVirtual);
        key(VK_ESCAPE, 1, true);
        key(VK_ESCAPE, 1, false);
        checkAction(0);
        menuSelect(DestroyVirtual);
        menuSelect(ConfirmDestroy);
        checkAction(5);
        menuSelect(DestroyVirtual);
        assert(virtualPanel.confirming);
        proc(window, UpdateVirtual, 0, 0);
        assert(!virtualPanel.confirming);
        action(Preset);
        chrome::count = oldCount;
        inputMode = oldMode;
        inputVersion = oldVersion;
        action(Preset);
        assert(!available(VirtualTab) && available(ResetVideo));
    }
    menuSelect(NativeView);
    assert(zoomPermille == 1000 && pixelPerfect() && !available(SharpLevel + 3));
    assert(std::any_of(tools.begin(), tools.end(), [](const Tool &t) {
        return t.id == Preset && t.name.find(L"100%") != std::wstring::npos;
    }));
    menuSelect(Larger);
    assert(zoomPermille > 1000 && available(SharpLevel + 3));
    menuSelect(Smaller);
    assert(pixelPerfect());
    menuSelect(FitView);
    for (int i = 0; i < 4; i++) {
        menuSelect(SharpLevel + i);
        assert(sharpness == i && currentCrop.sharpness == i);
    }
    menuSelect(ResetDisplay);
    assert(sharpness == 2 && zoomPermille == 0);
    action(Preset);
    assert(!menu);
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
    assert(!viewer_pending() && viewer_wake());
    checkTakeover(mouse, screen);
    ResetEvent(viewer_wake());
    proc(window, WM_MOUSEMOVE, 0, MAKELPARAM(mouse.x, mouse.y));
    assert(viewer_pending() && WaitForSingleObject(viewer_wake(), 0) == WAIT_OBJECT_0);
    assert(WaitForSingleObject(viewer_wake(), 0) == WAIT_TIMEOUT);
    Event e{};
    assert(viewer_poll(&e) == 1 && e.type == 1);
    assert(std::abs(e.a / 65535. - u) < .001 && std::abs(e.b / 65535. - v) < .001);
    shortcut('C', 46);
    const int expected[][2] = {{29, 1}, {46, 1}, {46, 0}, {29, 0}};
    for (auto pair : expected) {
        assert(viewer_poll(&e) == 1 && e.type == 2 && e.a == pair[0] && e.b == pair[1]);
    }
    menuSelect(FitView);
    action(Preset);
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
    checkKeyboard();
    DestroyWindow(window);
    assert(!themeIcon);
    Gdiplus::GdiplusShutdown(token);
    CoUninitialize();
    puts("Viewer: cross-monitor maximize/restore, picture panel and tabs, sharpening, shortcuts, anchored Ctrl+wheel, "
         "input mapping, dual-screen crop, cursor clipping passed");
}
