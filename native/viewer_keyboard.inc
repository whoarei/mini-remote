// One route per physical scan (including the extended bit). A release never
// re-evaluates a shortcut against a menu, target or modifier that has changed.
enum class Route { Local, Pending, Used, Remote };
struct Press {
    int scan;
    Route route;
};
std::vector<Press> keyboard;

enum Modifier { CtrlMask = 1, ShiftMask = 2, AltMask = 4, WinMask = 8 };
int modifier(int scan) {
    switch (scan) {
    case 0x1d:
    case 0x11d:
        return CtrlMask;
    case 0x2a:
    case 0x36:
        return ShiftMask;
    case 0x38:
    case 0x138:
        return AltMask;
    case 0x15b:
    case 0x15c:
        return WinMask;
    default:
        return 0;
    }
}
int heldModifiers() {
    int mask = 0;
    for (const auto &press : keyboard)
        if (press.route != Route::Local)
            mask |= modifier(press.scan);
    return mask;
}
int modifiers() {
    int mask = heldModifiers();
    // A modifier can predate focus. It can disqualify a local shortcut,
    // but must never be invented as a remote key-down.
    if (GetKeyState(VK_CONTROL) < 0)
        mask |= CtrlMask;
    if (GetKeyState(VK_SHIFT) < 0)
        mask |= ShiftMask;
    if (GetKeyState(VK_MENU) < 0)
        mask |= AltMask;
    if (GetKeyState(VK_LWIN) < 0 || GetKeyState(VK_RWIN) < 0)
        mask |= WinMask;
    return mask;
}
bool blockedModifiers(int mask) {
    // Never turn a chord started in a menu, another app or another
    // controller's turn into a bare key on this desktop.
    return (mask & ~heldModifiers()) || std::any_of(keyboard.begin(), keyboard.end(), [](const Press &p) {
               return p.route == Route::Local && modifier(p.scan);
           });
}
void resetInput(bool keepCtrl) {
    // Keys physically held across a boundary stay local until released.
    // A zoom is different: the same Ctrl can start another chord.
    for (auto &press : keyboard)
        press.route = keepCtrl && modifier(press.scan) == CtrlMask && press.route != Route::Local
                          ? Route::Used
                          : Route::Local;
    wheelCarry = 0;
    dragCandidate = dragMoved = false;
    mouseGate = {};
    if (GetCapture() == window)
        ReleaseCapture();
}
void flushModifiers() {
    if (menu || !keyboardReady())
        return;
    for (auto &press : keyboard) {
        if (press.route == Route::Pending || press.route == Route::Used) {
            emit({2, press.scan, 1});
            press.route = Route::Remote;
        }
    }
}
void useCtrlLocally() {
    for (auto &press : keyboard) {
        if (modifier(press.scan) == CtrlMask && press.route != Route::Local) {
            if (press.route == Route::Remote)
                emit({2, press.scan, 0});
            press.route = Route::Used;
        }
    }
}
void keyEvent(WPARAM key, LPARAM flags, bool down) {
    const int scan = int((flags >> 16) & 511);
    auto held =
        std::find_if(keyboard.begin(), keyboard.end(), [scan](const Press &p) { return p.scan == scan; });
    if (!down) {
        if (held == keyboard.end())
            return;
        if (held->route == Route::Pending)
            flushModifiers(); // A standalone Ctrl or Alt tap.
        if (held->route == Route::Remote)
            emit({2, scan, 0});
        keyboard.erase(held);
        if (modifier(scan) == CtrlMask && !(modifiers() & CtrlMask))
            wheelCarry = 0;
        return;
    }
    if (held != keyboard.end() || (flags & (1 << 30))) {
        if (held != keyboard.end() && held->route == Route::Remote && !modifier(scan) && !menu &&
            keyboardReady())
            emit({2, scan, 1});
        else if (virtualPanel.edit && (key == VK_BACK || (key >= '0' && key <= '9') ||
                                       (key >= VK_NUMPAD0 && key <= VK_NUMPAD9)))
            virtualPanel.key(key);
        return;
    }

    const int mods = modifiers() | ((flags & (1 << 29)) ? AltMask : 0);
    const bool blocked = blockedModifiers(mods & ~modifier(scan));
    const bool ctrlOnly =
        mods == CtrlMask && std::none_of(keyboard.begin(), keyboard.end(), [](const Press &p) {
            return p.route == Route::Remote && modifier(p.scan) != CtrlMask;
        });
    keyboard.push_back({scan, Route::Local});
    if (key == VK_F4 && mods == AltMask) {
        running = false;
        return;
    }
    if (virtualPanel.key(key)) {
        if (key == VK_ESCAPE)
            positionDock();
        return;
    }
    if (key == VK_ESCAPE && menu) {
        menu = 0;
        positionDock();
        return;
    }
    if (preferences.zoomShortcuts && ctrlOnly && (!menu || settingsPanel()) &&
        (key == '0' || key == '1' || key == VK_NUMPAD0 || key == VK_NUMPAD1)) {
        zoomTo((key == '0' || key == VK_NUMPAD0) ? 0 : 1000);
        return;
    }
    if (menu)
        return;
    if (key == VK_F11 && !mods && !blocked) {
        fullscreen();
        return;
    }
    if (needsTargetClick && ownsInput())
        reveal();
    if (!keyboardReady() || blocked || !scan)
        return;
    if (key == VK_ESCAPE && !mods) {
        dragCandidate = false;
        if (dragMoved) {
            emit({2, scan, 1});
            emit({2, scan, 0});
            resetInput();
            emit({4});
            return;
        }
    }
    if (clipboardKeys && ctrlOnly && (key == 'C' || key == 'V')) {
        useCtrlLocally();
        emit({17, key == 'C' ? 2 : 3, selected, 0, int(GetClipboardSequenceNumber())});
        return;
    }
    // Wait for a second key before sending Ctrl or Alt. Local zoom, shared
    // clipboard actions and Alt+F4 must not leak a bare modifier.
    if ((modifier(scan) == CtrlMask || modifier(scan) == AltMask) && !mouseGate.buttons &&
        !std::any_of(keyboard.begin(), keyboard.end(),
                     [](const Press &p) { return p.route == Route::Remote; })) {
        keyboard.back().route = Route::Pending;
        return;
    }
    flushModifiers();
    keyboard.back().route = Route::Remote;
    // Keep Ctrl+X a normal physical chord. Stamp its first press here,
    // before the user can copy something else while the worker is busy.
    // A previous letter can still be down when Ctrl+X reaches the app.
    // A Ctrl+C sent as physical keys likewise keeps the source remote.
    const bool cut = clipboardKeys && mods == CtrlMask && (key == 'X' || key == 'C');
    emit({2, scan, 1, cut, cut ? int(GetClipboardSequenceNumber()) : 0});
}
bool zoomWheel(WPARAM state, LPARAM loc) {
    const auto buttons = GET_KEYSTATE_WPARAM(state);
    if (!preferences.zoomShortcuts || !(buttons & MK_CONTROL) || (buttons & MK_SHIFT) ||
        (modifiers() & ~CtrlMask) || menu || (!hidden && GetForegroundWindow() != window))
        return false;
    POINT p{GET_X_LPARAM(loc), GET_Y_LPARAM(loc)};
    ScreenToClient(window, &p);
    useCtrlLocally();
    wheelCarry += GET_WHEEL_DELTA_WPARAM(state);
    int steps = wheelCarry / WHEEL_DELTA;
    wheelCarry %= WHEEL_DELTA;
    if (steps) {
        const int carry = wheelCarry;
        stepZoom(steps, &p);
        wheelCarry = carry;
    }
    return true;
}
