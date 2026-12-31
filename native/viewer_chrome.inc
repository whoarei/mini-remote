// Win32 controls on the viewer's UI thread. Coordinates for painting and
// hit-testing are expressed in DIPs. The canvas and pan offsets use pixels.
namespace chrome {
using namespace Gdiplus;
constexpr DWORD Surface = 0xff182231, Bar = 0xff101824, Light = 0xffedf3fe, Muted = 0xffadbbcf,
                Hover = 0xff2d3b50, Line = 0xff354359, Green = 0xff51dbb0,
                Red = 0xffff8f90;
DWORD accent = 0xff92baff;
HICON themeIcon = nullptr;
enum {
    Monitor = 100,
    Sound = 200,
    Preset,
    Expand,
    Pin,
    Disconnect,
    Collapse,
    Minimize,
    Maximize,
    Close,
    Show,
    More,
    InputMenu,
    ControlAction,
    ClipboardPull,
    ClipboardPaste,
    MouseDelay,
    Profile = 300,
    SharpLevel = 310,
    FitView = 320,
    NativeView,
    Smaller,
    Larger,
    Mute,
    Gain,
    Follow,
    DefaultSource,
    ManualSource
};
struct Tool {
    int id, x, width;
    std::wstring name;
};
std::vector<Tool> tools;
SoundMenu sound;
int unmuteVolume = 70;
bool adjustingVolume = false;
constexpr const wchar_t *names[] = {L"流畅", L"标准", L"高清", L"极清"};
constexpr const wchar_t *sharpNames[] = {L"关", L"低", L"中", L"高"};
bool videoModes = false;
int count = 0, view = 1, quality = 2, selected = 0, hover = 0, titleHover = 0, menu = 0, barWidth = 0,
    popupX = 0;
int fps = 0, rtt = 0, panX = 0, panY = 0;
uint32_t bitrate = 0;
bool dual = false, pinned = false, collapsed = false, busy = false;
int sharpness = 2, zoomPermille = 0, wheelCarry = 0;
ULONGLONG lastPan = 0, lastZoom = 0;
bool viewReady = false, switchingDesktop = false;
bool localKeys[256]{};
int ctrlScan = 0;
bool ctrlSent = false, ctrlLocal = false;
bool clipboardAvailable = true, clipboardKeys = false;
bool fileDrags = false;
POINT leftPress{};
bool dragCandidate = false;
std::wstring clipboardNotice;
ULONGLONG clipboardUntil = 0;
// Values 1..7 match mini_core::control::Mode. 0 and 8 are local-only.
enum InputMode { Legacy, Owner, Free, Busy, Idle, Held, Local, Paused, Watch };
int inputMode = Legacy;
uint64_t inputOwner = 0;
desktop::MouseGate mouseGate;
constexpr int delays[] = {0, 300, 500, -1};
bool ownsInput() { return inputMode == Owner || inputMode == Legacy; }
bool canClaim() { return inputMode == Free || inputMode == Idle; }
bool canChangeOwner() { return canClaim() || inputMode == Busy || inputMode == Owner; }
void resetInput() {
    dragCandidate = false;
    mouseGate = {};
    ctrlScan = wheelCarry = 0;
    ctrlSent = ctrlLocal = false;
    if (GetCapture() == window)
        ReleaseCapture();
}
std::wstring controlLabel(bool compact) {
    switch (inputMode) {
    case Legacy: return L"旧版共享";
    case Owner: return mouseGate.active ? L"已控制" : L"待激活";
    case Busy:
        return compact ? L"他人操作" : L"#" + std::to_wstring(inputOwner) + L" 操作中";
    case Held: return L"操作中";
    case Idle:
    case Free: return L"可接管";
    case Local: return L"本机优先";
    case Watch: return L"仅观看";
    default: return L"已暂停";
    }
}
std::wstring controlActionLabel() {
    switch (inputMode) {
    case Legacy: return L"旧版被控端 · 共享输入";
    case Owner: return L"释放控制";
    case Busy: return L"接管控制 · 当前 #" + std::to_wstring(inputOwner);
    case Free:
    case Idle: return L"接管控制 · 也可单击画面";
    case Held: return L"请等待对方松开键鼠";
    case Local: return L"对方正在本机操作";
    case Watch: return L"仅观看";
    default: return L"对方已暂停远程输入";
    }
}
void leaveImage() {
    const bool active = mouseGate.active;
    mouseGate.leave();
    if (active != mouseGate.active)
        InvalidateRect(dock, nullptr, FALSE);
}
int shownWidth = 0, shownHeight = 0;
bool pixelPerfect() { return shownWidth == layoutWidth && shownHeight == layoutHeight; }
ULONGLONG lastTouch = 0;
int dpi = 96;
int px(int value) { return MulDiv(value, dpi, 96); }
int dip(int value) { return MulDiv(value, 96, dpi); }
int top() { return full ? 0 : px(40); }
void fullscreen();

void roundRect(Graphics &g, DWORD color, int x, int y, int width, int height, int r) {
    GraphicsPath p;
    int d = 2 * r;
    p.AddArc(x, y, d, d, 180, 90);
    p.AddArc(x + width - d, y, d, d, 270, 90);
    p.AddArc(x + width - d, y + height - d, d, d, 0, 90);
    p.AddArc(x, y + height - d, d, d, 90, 90);
    p.CloseFigure();
    SolidBrush b{Color(color)};
    g.FillPath(&b, &p);
}
void label(Graphics &g, const std::wstring &text, int x, int y, int width, int height, DWORD color,
           int size = 13, bool bold = false, bool center = false) {
    Gdiplus::Font font(L"Microsoft YaHei UI", REAL(size), bold ? FontStyleBold : FontStyleRegular,
                       UnitPixel);
    StringFormat f;
    f.SetLineAlignment(StringAlignmentCenter);
    f.SetAlignment(center ? StringAlignmentCenter : StringAlignmentNear);
    f.SetFormatFlags(StringFormatFlagsNoWrap);
    f.SetTrimming(StringTrimmingEllipsisCharacter);
    SolidBrush b{Color(color)};
    g.DrawString(text.c_str(), -1, &font, RectF(REAL(x), REAL(y), REAL(width), REAL(height)), &f, &b);
}
void glyph(Graphics &g, int id, int x, int y, DWORD color) {
    auto saved = g.Save();
    g.TranslateTransform(REAL(x), REAL(y));
    Pen p(Color(color), 1.55f);
    p.SetLineCap(LineCapRound, LineCapRound, DashCapRound);
    p.SetLineJoin(LineJoinRound);
    auto l = [&](int a, int b, int c, int d) { g.DrawLine(&p, a, b, c, d); };
    if (id >= Monitor && id < Sound || id == More) {
        g.DrawRectangle(&p, -8, -6, 16, 11);
        l(0, 5, 0, 8);
        l(-4, 8, 4, 8);
        if (id == Monitor)
            l(0, -6, 0, 5);
    } else
        switch (id) {
        case Preset:
            g.DrawRectangle(&p, -8, -6, 16, 12);
            l(-5, 2, -2, -1);
            l(-2, -1, 0, 1);
            l(0, 1, 4, -3);
            break;
        case Sound:
            l(-8, -3, -5, -3);
            l(-5, -3, 0, -7);
            l(0, -7, 0, 7);
            l(0, 7, -5, 3);
            l(-5, 3, -8, 3);
            l(-8, 3, -8, -3);
            if (preferences.volume) {
                g.DrawArc(&p, -4, -5, 8, 10, -42, 84);
                g.DrawArc(&p, -7, -8, 14, 16, -42, 84);
            } else {
                l(4, -2, 8, 2);
                l(4, 2, 8, -2);
            }
            break;
        case Expand:
            for (int i = 0; i < 4; i++) {
                if (full) {
                    l(3, 3, 8, 3);
                    l(3, 3, 3, 8);
                } else {
                    l(7, 7, 2, 7);
                    l(7, 7, 7, 2);
                }
                g.RotateTransform(90.f);
            }
            break;
        case Pin:
            if (!pinned)
                g.RotateTransform(35.f);
            l(-5, -7, 5, -7);
            l(-3, -7, -3, -1);
            l(3, -7, 3, -1);
            l(-3, -1, -6, 3);
            l(3, -1, 6, 3);
            l(-6, 3, 6, 3);
            l(0, 3, 0, 8);
            break;
        case Disconnect:
            g.DrawArc(&p, -7, -6, 14, 14, -55, 290);
            l(0, -8, 0, 0);
            break;
        case Collapse:
            l(-5, 2, 0, -3);
            l(0, -3, 5, 2);
            break;
        case Minimize:
            l(-5, 1, 5, 1);
            break;
        case Maximize:
            if (IsZoomed(window)) {
                g.DrawRectangle(&p, -5, -3, 8, 8);
                l(-2, -6, 6, -6);
                l(6, -6, 6, 2);
            } else
                g.DrawRectangle(&p, -5, -5, 10, 10);
            break;
        case Close:
            l(-5, -5, 5, 5);
            l(-5, 5, 5, -5);
            break;
        }
    g.Restore(saved);
}
int hitTitle(int x, int width) {
    if (x >= width - 44)
        return Close;
    if (x >= width - 88)
        return Maximize;
    if (x >= width - 132)
        return Minimize;
    return 0;
}
void brand(Graphics &g, int x, int y, int size) {
    auto state = g.Save();
    g.TranslateTransform(float(x), float(y));
    g.ScaleTransform(size / 64.f, size / 64.f);
    Pen pen(Color(accent), 5.5f);
    pen.SetLineCap(LineCapRound, LineCapRound, DashCapRound);
    pen.SetLineJoin(LineJoinRound);
    GraphicsPath screen;
    screen.AddArc(5, 7, 12, 12, 180, 90);
    screen.AddArc(47, 7, 12, 12, 270, 90);
    screen.AddArc(47, 34, 12, 12, 0, 90);
    screen.AddArc(5, 34, 12, 12, 90, 90);
    screen.CloseFigure();
    g.DrawPath(&pen, &screen);
    g.DrawLine(&pen, 21, 57, 43, 57);
    g.DrawLine(&pen, 32, 46, 32, 57);
    Point graph[] = {{16, 31}, {26, 21}, {36, 32}, {48, 20}};
    g.DrawLines(&pen, graph, 4);
    g.Restore(state);
}
void applyTheme(HWND hwnd, DWORD rgb, const wchar_t *file) {
    accent = 0xff000000 | rgb;
    HICON icon = nullptr;
    if (taskbar::apply(hwnd, file))
        icon = static_cast<HICON>(LoadImageW(nullptr, file, IMAGE_ICON, 64, 64, LR_LOADFROMFILE));
    if (!icon) {
        Bitmap bitmap(64, 64, PixelFormat32bppARGB);
        {
            Graphics g(&bitmap);
            g.Clear(Color(0, 0, 0, 0));
            g.SetSmoothingMode(SmoothingModeAntiAlias);
            brand(g, 0, 0, 64);
        }
        bitmap.GetHICON(&icon);
    }
    if (icon) {
        SetClassLongPtrW(hwnd, GCLP_HICON, LONG_PTR(icon));
        SetClassLongPtrW(hwnd, GCLP_HICONSM, LONG_PTR(icon));
        SendMessageW(hwnd, WM_SETICON, ICON_SMALL, LPARAM(icon));
        SendMessageW(hwnd, WM_SETICON, ICON_BIG, LPARAM(icon));
        if (themeIcon)
            DestroyIcon(themeIcon);
        themeIcon = icon;
    }
    InvalidateRect(hwnd, nullptr, FALSE);
    InvalidateRect(dock, nullptr, FALSE);
}
void title(Graphics &g, int width) {
    g.Clear(Color(Bar));
    brand(g, 13, 8, 24);
    label(g, L"mini-remote", 44, 0, 115, 40, Light, 15, true);
    SolidBrush dot{Color(allow ? Green : Muted)};
    g.FillEllipse(&dot, 158, 17, 7, 7);
    std::wstring target = switchingDesktop ? L"切换桌面中" : allow ? L"已连接" : L"连接中";
    if (allow && count > 1)
        target = L"显示器 " + std::to_wstring(selected);
    if (!clientId.empty())
        target = clientId + L" · " + target;
    label(g, target, 171, 0, 116, 40, Muted);
    if (width >= 1000)
        label(g, clientAddress, 294, 0, 150, 40, Muted, 12);
    wchar_t stats[144], scale[32];
    if (pixelPerfect())
        wcscpy_s(scale, L"100% · 1:1");
    else
        swprintf_s(scale, L"%.1f%%", 100. * shownWidth / layoutWidth);
    swprintf_s(stats, L"%d × %d   %s    %d fps    %.2f Mbps    %d ms", layoutWidth, layoutHeight, scale,
               fps, bitrate / 1000., rtt);
    if (width >= 800)
        label(g, stats, width - 549, 0, 410, 40, Muted, 12, false, true);
    else
        label(g, scale, width - 261, 0, 115, 40, Muted, 12, false, true);
    for (int i = 0; i < 3; i++) {
        int id = Minimize + i, x = width - 132 + i * 44;
        if (titleHover == id) {
            SolidBrush b{Color(id == Close ? 0xffc83247 : Hover)};
            g.FillRectangle(&b, x, 0, 44, 40);
        }
        glyph(g, id, x + 22, 20, Light);
    }
}
template <class F> void paint(HWND hwnd, int height, F draw) {
    PAINTSTRUCT ps;
    HDC dc = BeginPaint(hwnd, &ps);
    RECT r;
    GetClientRect(hwnd, &r);
    if (r.right > 0 && height > 0) {
        HDC memory = CreateCompatibleDC(dc);
        HBITMAP bmp = CreateCompatibleBitmap(dc, r.right, height);
        auto original = SelectObject(memory, bmp);
        {
            Graphics g(memory);
            g.SetSmoothingMode(SmoothingModeAntiAlias);
            g.SetTextRenderingHint(TextRenderingHintClearTypeGridFit);
            g.ScaleTransform(dpi / 96.f, dpi / 96.f);
            draw(g, dip(r.right));
        }
        BitBlt(dc, 0, 0, r.right, height, memory, 0, 0, SRCCOPY);
        SelectObject(memory, original);
        DeleteObject(bmp);
        DeleteDC(memory);
    }
    EndPaint(hwnd, &ps);
}
#include "viewer_picture.inc"
int options() { return menu == InputMenu ? 7 : menu == Sound ? 5 : count + (dual ? 1 : 0); }
int optionHeight() { return menu == InputMenu && shortPanel ? 26 : 36; }
int optionId(int i) {
    if (menu == InputMenu) {
        if (!i)
            return canChangeOwner() && allow ? ControlAction : 0;
        if (i <= 2)
            return allow && ownsInput() && clipboardAvailable ? ClipboardPull + i - 1 : 0;
        return MouseDelay + i - 3;
    }
    if (menu == Sound)
        return i == 0 ? 0 : Gain + i - 1;
    return Monitor + (i < count ? i + 1 : 0);
}
std::wstring displayName(int id) { return id ? L"显示器 " + std::to_wstring(id) : L"双屏并排"; }
int hitDock(int x, int y) {
    if (collapsed)
        return Show;
    if (y >= 7 && y < 43)
        for (auto &t : tools)
            if (x >= t.x && x < t.x + t.width)
                return t.id;
    if (settingsPanel())
        return settingsHit(x, y);
    if (menu == Sound && y >= 98 && y < 134) {
        if (x >= popupX && x < popupX + 40)
            return Mute;
        return x >= popupX + 40 && x < popupX + 169 ? Gain : 0;
    }
    if (menu && x >= popupX && x < popupX + 222 && y >= 62 && y < 62 + options() * optionHeight())
        return optionId((y - 62) / optionHeight());
    return 0;
}
void drawSound(Graphics &g) {
    label(g, sound.current, popupX + 14, 62, 196, 34, Muted, 12);
    if (hover == Mute)
        roundRect(g, Hover, popupX + 6, 98, 34, 34, 6);
    glyph(g, Sound, popupX + 23, 115, Light);
    int volume = preferences.volume;
    int knob = popupX + 47 + MulDiv(volume, 114, 100);
    Pen track(Color(Line), 4), level(Color(accent), 4);
    g.DrawLine(&track, popupX + 47, 115, popupX + 161, 115);
    g.DrawLine(&level, popupX + 47, 115, knob, 115);
    SolidBrush thumb{Color(Light)};
    g.FillEllipse(&thumb, knob - 5, 110, 10, 10);
    label(g, std::to_wstring(volume) + L"%", popupX + 173, 98, 44, 34, Light, 12);
    constexpr const wchar_t *modes[] = {L"跟随屏幕", L"系统默认", L"手动指定"};
    for (int i = 0; i < 3; ++i) {
        bool active = i == (sound.selected == -2 ? 0 : sound.selected == -1 ? 1 : 2);
        int y = 134 + i * 36;
        if (active || hover == Follow + i)
            roundRect(g, active ? (accent & 0x30ffffff) : Hover, popupX + 6, y, 210, 34, 6);
        label(g, modes[i], popupX + 17, y, 90, 34, active ? accent : Light, 13, true);
        if (i == 0 && selected > 0)
            label(g, displayName(selected), popupX + 135, y, 74, 34, Muted, 12);
        if (i == 2)
            label(g, sound.names.empty() ? L"无可用设备" : L"选择设备  ›", popupX + 135, y, 77, 34, Muted,
                  12);
    }
}
void drawDock(Graphics &g, int width) {
    g.Clear(Color(Surface));
    if (collapsed) {
        roundRect(g, Muted, width / 2 - 15, 4, 30, 3, 1);
        return;
    }
    int prev = tools.front().x;
    for (auto &t : tools) {
        if (t.x - prev >= 12) {
            Pen pen{Color(Line)};
            g.DrawLine(&pen, t.x - 8, 13, t.x - 8, 37);
        }
        bool current = t.id == Monitor + view || t.id == More || t.id == menu;
        bool enabled = (t.id == Preset && zoomPermille != 0) || (t.id == Pin && pinned);
        if (current || hover == t.id || enabled)
            roundRect(g, current ? accent : (enabled ? (accent & 0x30ffffff) : Hover), t.x, 7, t.width, 36, 8);
        DWORD color = t.id == Disconnect ? Red : current ? Bar : (enabled ? accent : Light);
        if (t.id == InputMenu) {
            auto text = controlLabel(t.width < 100);
            label(g, text, t.x + 1, 7, t.width - 2, 36,
                  current ? Bar : ownsInput() && mouseGate.active ? Green : canClaim() ? accent : Light,
                  13, true, true);
            prev = t.x + t.width;
            continue;
        }
        glyph(g, t.id, t.x + (t.name.empty() ? t.width / 2 : 18), 25, color);
        if (!t.name.empty())
            label(g, t.name, t.x + 32, 7, t.width - 34, 36, color, 13);
        if (t.id == Preset || t.id == More || (t.id == Sound && !t.name.empty())) {
            int x = t.x + t.width - 15;
            Pen p(Color(color), 1.4f);
            g.DrawLine(&p, x - 4, 23, x, 27);
            g.DrawLine(&p, x, 27, x + 4, 23);
        }
        prev = t.x + t.width;
    }
    if (!menu && clipboardUntil) {
        label(g, clipboardNotice, 8, PanelTop, width - 16, 34, Light, 13, false, true);
    } else if (menu == InputMenu) {
        const std::wstring names[] = {controlActionLabel(), L"取回远端剪贴板", L"粘贴本机文字", L"鼠标移入立即转发",
                                     L"持续移动 300 ms（推荐）", L"持续移动 500 ms", L"点击后激活"};
        for (int i = 0; i < options(); i++) {
            const int id = optionId(i), y = 62 + i * optionHeight(), h = optionHeight() - 2;
            const bool active = i >= 3 && delays[i - 3] == preferences.mouseDelay;
            if (active || (id && hover == id))
                roundRect(g, active ? (accent & 0x30ffffff) : Hover, popupX + 6, y, 210, h, 6);
            label(g, names[i], popupX + 16, y, 194, h,
                  !id ? Muted : active || !i ? accent : Light, 13, !i || active);
            if (i == 2 && clipboardKeys)
                label(g, L"Ctrl+V", popupX + 155, y, 58, h, Muted, 12);
        }
    } else if (menu == Sound) {
        drawSound(g);
    } else if (settingsPanel()) {
        drawSettings(g);
    } else if (menu == More) {
        for (int i = 0; i < options(); i++) {
            int id = optionId(i), y = 62 + i * 36;
            bool active = id == Monitor + view;
            if (active || hover == id)
                roundRect(g, active ? (accent & 0x30ffffff) : Hover, popupX + 6, y, 210, 34, 6);
            label(g, displayName(id - Monitor), popupX + 18, y, 188, 34, active ? accent : Light, 13,
                  true);
        }
    }
}
void positionDock() {
    RECT r;
    GetClientRect(window, &r);
    if (!dock || !r.right || IsIconic(window))
        return;
    bool compact = dip(r.right) < 1010, narrow = dip(r.right) < 760;
    sideBySide = dip(r.right) >= ColumnWidth * 2 + 16;
    shortPanel = dip(r.bottom - top()) < 12 + PanelTop + 224 + 6;
    if (menu == InputMenu)
        shortPanel = dip(r.bottom - top()) < 12 + 68 + 36 * options();
    tools.clear();
    int x = 8;
    auto add = [&](int id, int width, std::wstring text = L"") {
        tools.push_back({id, x, width, text});
        if (id == menu)
            popupX = x;
        x += width + 2;
    };
    if (count > 1) {
        if (count == 2 && !compact) {
            for (int i = 1; i <= count; ++i)
                add(Monitor + i, 94, displayName(i));
            if (dual)
                add(Monitor, 98, displayName(0));
        } else {
            add(More, narrow ? 86 : 128,
                narrow ? (view ? L"屏 " + std::to_wstring(view) : L"双屏") : displayName(view));
        }
        x += narrow ? 10 : 14;
    }
    add(Preset, narrow ? 122 : 160, narrow ? L"画面设置" : L"画面设置  " + scaleText());
    if (inputMode != Watch)
        add(InputMenu, narrow ? 68 : 106);
    add(Sound, narrow ? 36 : 88, narrow ? L"" : L"声音");
    add(Expand, compact ? 38 : 76, compact ? L"" : full ? L"还原" : L"全屏");
    x += narrow ? 10 : 14;
    add(Pin, 38);
    add(Collapse, 34);
    x += narrow ? 10 : 14;
    add(Disconnect, compact ? 40 : 76, compact ? L"" : L"断开");
    barWidth = x + 6;
    // A single-screen toolbar is narrower than the open two-column panel.
    // Center each independently so opening it never moves the toolbar buttons.
    int dockWidth = settingsPanel() ? std::max(barWidth, popupWidth()) : barWidth;
    int barX = (dockWidth - barWidth) / 2;
    for (auto &t : tools)
        t.x += barX;
    popupX = settingsPanel() ? (dockWidth - popupWidth()) / 2
                             : std::clamp(popupX, 0, barWidth - popupWidth());
    int width = px(collapsed ? 62 : dockWidth), height = px(collapsed         ? 12
                                                           : settingsPanel() ? PanelTop + panelHeight()
                                                           : menu            ? 68 + optionHeight() * options()
                                                           : clipboardUntil  ? PanelTop + 34
                                                                             : 50);
    HRGN bar = CreateRoundRectRgn(px(barX), 0, px(barX + (collapsed ? 62 : barWidth)) + 1,
                                  px(collapsed ? 12 : 50) + 1, px(22), px(22));
    if ((menu || clipboardUntil) && !collapsed) {
        HRGN sub = CreateRoundRectRgn(menu ? px(popupX) : 0, px(PanelTop),
                                      menu ? px(popupX + popupWidth()) + 1 : width, height + 1,
                                      px(20), px(20));
        CombineRgn(bar, bar, sub, RGN_OR);
        DeleteObject(sub);
    }
    if (!SetWindowRgn(dock, bar, TRUE))
        DeleteObject(bar);
    SetWindowPos(dock, HWND_TOP, (r.right - width) / 2, top() + (collapsed ? 0 : px(12)), width, height,
                 SWP_NOACTIVATE | SWP_SHOWWINDOW);
    InvalidateRect(dock, nullptr, FALSE);
    InvalidateRect(viewport, nullptr, TRUE);
}
void redrawTitle() {
    RECT r;
    GetClientRect(window, &r);
    r.bottom = top();
    InvalidateRect(window, &r, FALSE);
}
void reveal() {
    lastTouch = GetTickCount64();
    if (collapsed) {
        collapsed = false;
        positionDock();
    }
}
void timer() {
    if (clipboardUntil && GetTickCount64() >= clipboardUntil) {
        clipboardUntil = 0;
        positionDock();
    }
    if (virtualPanel.deadline) {
        if (GetTickCount64() >= virtualPanel.deadline) {
            virtualPanel.choose(RestoreMode);
            menu = 0;
            positionDock();
        } else {
            InvalidateRect(dock, nullptr, FALSE);
        }
    }
    if (hidden || IsIconic(window))
        return;
    POINT p{};
    GetCursorPos(&p);
    ScreenToClient(window, &p);
    RECT r;
    GetClientRect(window, &r);
    bool over =
        GetForegroundWindow() == window && p.x >= 0 && p.x < r.right && p.y >= 0 && p.y < r.bottom;
    if (over && p.y <= top() + px(10) && abs(p.x - r.right / 2) < px(190) && !dragStart)
        reveal();
    else if (!collapsed && !pinned && !menu && GetTickCount64() - lastTouch > 2300) {
        POINT c{};
        GetCursorPos(&c);
        if (WindowFromPoint(c) != dock) {
            collapsed = true;
            hover = 0;
            positionDock();
        }
    }
}
void updateStatus(WPARAM a, LPARAM b) {
    if (!LOWORD(a) || selected != LOWORD(a))
        resetInput();
    allow = LOWORD(a) != 0;
    if (allow)
        selected = LOWORD(a);
    fps = HIWORD(a);
    rtt = LOWORD(b);
    bitrate = uint32_t(uint64_t(b) >> 16);
    if (settingsPanel())
        InvalidateRect(dock, nullptr, FALSE);
    redrawTitle();
}
void placeCanvas(int vw, int vh) {
    panX = std::clamp(panX, 0, std::max(0, shownWidth - vw));
    panY = std::clamp(panY, 0, std::max(0, shownHeight - vh));
    int left = std::max(0, (vw - shownWidth) / 2);
    int y = std::max(0, (vh - shownHeight) / 2);
    // Use the full virtual rectangle for hit testing. Render only the visible
    // crop, including at 1:1, to bound GPU allocation on zoomed dual monitors.
    area = {left - panX, top() + y - panY, left - panX + shownWidth, top() + y - panY + shownHeight};
    {
        std::lock_guard<std::mutex> guard(cropLock);
        currentCrop = {UINT(shownWidth), UINT(shownHeight), UINT(panX), UINT(panY), sharpness};
    }
    MoveWindow(canvas, left, y, std::min(shownWidth, vw), std::min(shownHeight, vh), TRUE);
}
void layout(const POINT *anchor = nullptr) {
    if (!viewport || !canvas || busy || IsIconic(window))
        return;
    busy = true;
    const auto previous = area;
    RECT r;
    GetClientRect(window, &r);
    int ww = std::max(1L, r.right), hh = std::max(1L, r.bottom - top());
    SetWindowPos(viewport, HWND_BOTTOM, 0, top(), ww, hh, SWP_NOACTIVATE);
    bool sx = false, sy = false;
    if (zoomPermille) {
        int sw = GetSystemMetricsForDpi(SM_CXVSCROLL, dpi),
            sh = GetSystemMetricsForDpi(SM_CYHSCROLL, dpi);
        int scaledWidth = MulDiv(layoutWidth, zoomPermille, 1000);
        int scaledHeight = MulDiv(layoutHeight, zoomPermille, 1000);
        for (int i = 0; i < 2; i++) {
            sx = scaledWidth > ww - (sy ? sw : 0);
            sy = scaledHeight > hh - (sx ? sh : 0);
        }
    }
    ShowScrollBar(viewport, SB_HORZ, sx);
    ShowScrollBar(viewport, SB_VERT, sy);
    RECT v;
    GetClientRect(viewport, &v);
    int vw = std::max(1L, v.right), vh = std::max(1L, v.bottom);
    double factor = zoomPermille ? zoomPermille / 1000.
                                 : std::min(double(vw) / layoutWidth, double(vh) / layoutHeight);
    int width = std::max(1, int(std::round(layoutWidth * factor)));
    int height = std::max(1, int(std::round(layoutHeight * factor)));
    shownWidth = width;
    shownHeight = height;
    if (anchor && previous.right > previous.left && previous.bottom > previous.top) {
        double u = double(anchor->x - previous.left) / std::max(1L, previous.right - previous.left - 1);
        double v = double(anchor->y - previous.top) / std::max(1L, previous.bottom - previous.top - 1);
        panX = desktop::anchoredPan(u, anchor->x, width, vw);
        panY = desktop::anchoredPan(v, anchor->y - top(), height, vh);
    }
    auto scroll = [&](int axis, int size, int page, int &pos) {
        pos = std::clamp(pos, 0, std::max(0, size - page));
        SCROLLINFO si{sizeof(si), SIF_RANGE | SIF_PAGE | SIF_POS, 0, size - 1, UINT(page), pos};
        if (size > page)
            SetScrollInfo(viewport, axis, &si, TRUE);
    };
    scroll(SB_HORZ, width, vw, panX);
    scroll(SB_VERT, height, vh, panY);
    if (!hidden && (width > vw || height > vh))
        SetTimer(window, 2, 20, nullptr);
    else
        KillTimer(window, 2);
    placeCanvas(vw, vh);
    placeFiles();
    positionDock();
    redrawTitle();
    busy = false;
}
void noteSettings() { emit({9, zoomPermille, sharpness, pinned}); }
void zoomTo(int value, const POINT *cursor = nullptr) {
    resetInput();
    RECT v;
    GetClientRect(viewport, &v);
    POINT anchor{v.right / 2, top() + v.bottom / 2};
    if (cursor && PtInRect(&area, *cursor))
        anchor = *cursor;
    if (!cursor && view == 0 && !zoomPermille && value && selected > 0)
        anchor.x = area.left + shownWidth * (selected == 2 ? 3 : 1) / 4;
    if (GetCapture() == window)
        ReleaseCapture();
    emit({4});
    if (!settingsPanel())
        menu = 0;
    zoomPermille = value;
    lastZoom = GetTickCount64();
    layout(&anchor);
    emit({8, pixelPerfect(), shownWidth, shownHeight});
    noteSettings();
}
void stepZoom(int steps, const POINT *p = nullptr) {
    auto current = zoomPermille ? zoomPermille / 1000. : double(shownWidth) / layoutWidth;
    zoomTo(desktop::scaleStep(current, steps), p);
}
void followEdge() {
    auto now = GetTickCount64();
    int elapsed = int(std::min<ULONGLONG>(now - lastPan, 45));
    lastPan = now;
    if (!zoomPermille || !allow || hidden || dragStart || menu || now - lastZoom < 350 ||
        GetForegroundWindow() != window || IsIconic(window) || GetKeyState(VK_CONTROL) < 0)
        return;
    POINT p{};
    GetCursorPos(&p);
    if (WindowFromPoint(p) == dock)
        return;
    ScreenToClient(viewport, &p);
    RECT v;
    GetClientRect(viewport, &v);
    if (!PtInRect(&v, p))
        return;
    int x = std::clamp(panX + desktop::edgeStep(p.x, v.right, px(20), elapsed), 0,
                       std::max(0, shownWidth - int(v.right)));
    int y = std::clamp(panY + desktop::edgeStep(p.y, v.bottom, px(20), elapsed), 0,
                       std::max(0, shownHeight - int(v.bottom)));
    if (x == panX && y == panY)
        return;
    panX = x;
    panY = y;
    SetScrollPos(viewport, SB_HORZ, x, TRUE);
    SetScrollPos(viewport, SB_VERT, y, TRUE);
    placeCanvas(v.right, v.bottom);
    p.y += top();
    if (ownsInput() && mouseGate.active && !mouseGate.waitMotion && PtInRect(&area, p))
        emit({1, MulDiv(p.x - area.left, 65535, std::max(1, shownWidth - 1)),
              MulDiv(p.y - area.top, 65535, std::max(1, shownHeight - 1)), 0, 0});
}
// Delay the Ctrl press until the next action distinguishes a local zoom
// gesture from a remote shortcut. Never forward the local key-up either.
void flushCtrl() {
    if (ctrlScan && !ctrlSent && !ctrlLocal && allow && !menu && ownsInput()) {
        emit({2, ctrlScan, 1});
        ctrlSent = true;
    }
}
bool zoomKey(WPARAM key, LPARAM flags, bool down) {
    if (key == VK_CONTROL) {
        if (down) {
            if (!ctrlScan)
                ctrlScan = int((flags >> 16) & 511);
            if (menu || !allow || !ownsInput())
                ctrlLocal = true;
        } else {
            if (!ctrlLocal)
                flushCtrl();
            if (ctrlSent)
                emit({2, ctrlScan, 0});
            ctrlSent = ctrlLocal = false;
            ctrlScan = wheelCarry = 0;
        }
        return true;
    }
    if (key < 256 && localKeys[key]) {
        if (!down)
            localKeys[key] = false;
        return true;
    }
    if (down && clipboardKeys && ctrlScan && !menu && allow && ownsInput() &&
        (key == 'C' || key == 'V') && GetKeyState(VK_MENU) >= 0 && GetKeyState(VK_SHIFT) >= 0 &&
        GetKeyState(VK_LWIN) >= 0 && GetKeyState(VK_RWIN) >= 0) {
        // Ctrl may still be held after selecting all in the remote application.
        if (ctrlSent)
            emit({2, ctrlScan, 0});
        ctrlSent = false;
        ctrlLocal = localKeys[key] = true;
        emit({17, key == 'C' ? 2 : 3, selected});
        return true;
    }
    if (down && (ctrlScan || GetKeyState(VK_CONTROL) < 0) && GetKeyState(VK_MENU) >= 0 &&
        (key == '0' || key == '1' || key == VK_NUMPAD0 || key == VK_NUMPAD1)) {
        localKeys[key] = true;
        ctrlLocal = true;
        ctrlSent = false;
        zoomTo((key == '0' || key == VK_NUMPAD0) ? 0 : 1000);
        return true;
    }
    if (down) {
        if (!menu && allow && ownsInput())
            ctrlLocal = false;
        flushCtrl();
    }
    return false;
}
bool zoomWheel(WPARAM state, LPARAM loc) {
    if (!(GET_KEYSTATE_WPARAM(state) & MK_CONTROL))
        return false;
    POINT p{GET_X_LPARAM(loc), GET_Y_LPARAM(loc)};
    ScreenToClient(window, &p);
    ctrlLocal = true;
    if (ctrlSent)
        emit({2, ctrlScan, 0});
    ctrlSent = false;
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
void fullscreen() {
    if (!full) {
        GetWindowPlacement(window, &normal);
        MONITORINFO mi{sizeof(mi)};
        GetMonitorInfoW(MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST), &mi);
        auto r = mi.rcMonitor;
        full = true;
        SetWindowLongPtrW(window, GWL_STYLE, WS_POPUP | WS_VISIBLE | WS_CLIPCHILDREN);
        SetWindowPos(window, nullptr, r.left, r.top, r.right - r.left, r.bottom - r.top,
                     SWP_FRAMECHANGED | SWP_NOZORDER);
    } else {
        full = false;
        SetWindowLongPtrW(window, GWL_STYLE, WS_OVERLAPPEDWINDOW | WS_VISIBLE | WS_CLIPCHILDREN);
        SetWindowPlacement(window, &normal);
        SetWindowPos(window, nullptr, 0, 0, 0, 0,
                     SWP_NOSIZE | SWP_NOMOVE | SWP_FRAMECHANGED | SWP_NOZORDER);
    }
    layout();
}
void setVolume(int value) {
    value = std::clamp(value, 0, 100);
    if (preferences.volume == value)
        return;
    if (value)
        unmuteVolume = value;
    else
        unmuteVolume = preferences.volume;
    preferences.volume = value;
    emit({11, value});
    InvalidateRect(dock, nullptr, FALSE);
}
void chooseSource() {
    if (sound.names.empty())
        return;
    HMENU list = CreatePopupMenu();
    if (!list)
        return;
    // This nested message loop may receive a refreshed remote device list.
    const int generation = sound.generation;
    for (size_t i = 0; i < sound.names.size(); ++i) {
        std::wstring name;
        for (wchar_t c : sound.names[i]) {
            if (c == L'&')
                name += L'&';
            name += c;
        }
        AppendMenuW(list, MF_STRING | (sound.selected == int(i) ? MF_CHECKED : 0), i + 1, name.c_str());
    }
    POINT at{px(popupX + 214), px(204)};
    ClientToScreen(dock, &at);
    int choice = TrackPopupMenu(list, TPM_RETURNCMD | TPM_NONOTIFY, at.x, at.y, 0, window, nullptr);
    DestroyMenu(list);
    if (choice)
        emit({10, choice - 1, generation});
}
void action(int id) {
    if (!id)
        return;
    if (virtualPanel.deadline && id != KeepMode && id != RestoreMode && id != Disconnect)
        return;
    virtualPanel.edit = 0;
    reveal();
    resetInput();
    emit({4});
    SetFocus(window);
    if (id == ControlAction && allow && canChangeOwner())
        emit({13, inputMode == Owner ? 3 : 2});
    if ((id == ClipboardPull || id == ClipboardPaste) && allow && ownsInput() && clipboardAvailable)
        emit({17, id == ClipboardPaste, selected});
    if (id >= MouseDelay && id < MouseDelay + 4)
        preferences.mouseDelay = delays[id - MouseDelay];
    if (id == Preset || id == More || id == Sound || id == InputMenu) {
        virtualPanel.confirming = false;
        menu = menu == id ? 0 : id;
        if (settingsPanel()) {
            ctrlScan = wheelCarry = 0;
            ctrlSent = ctrlLocal = false;
        }
        positionDock();
        return;
    }
    if (id == Mute || id == Follow || id == DefaultSource || id == ManualSource) {
        if (id == Mute)
            setVolume(preferences.volume ? 0 : unmuteVolume);
        else if (id == ManualSource)
            chooseSource();
        else
            emit({10, id == Follow ? -2 : -1, sound.generation});
        return;
    }
    if (settingsPanel() && id >= Profile) {
        if (id == VideoTab || id == DisplayTab || id == VirtualTab) {
            virtualPanel.confirming = false;
            displayPage = id == DisplayTab;
            if (!displayPage) virtualPanel.page = id == VirtualTab && virtualPanel.available();
        } else if (id >= VirtualReset && id <= KeepMode && virtualPanel.activePage()) {
            virtualPanel.choose(id);
            if (id == KeepMode || id == RestoreMode) {
                menu = 0;
                positionDock();
            }
        } else if ((id >= Profile && id <= AutoProfile) || (id >= FullHD && id <= ResetVideo)) {
            auto &p = preferences;
            int previousQuality = p.quality, previousRate = p.frameRate, previousNative = p.nativeVideo;
            if (id == ResetVideo) {
                p.quality = 4;
                p.nativeVideo = 1;
                p.frameRate = 60;
            } else if (id >= Profile && id <= AutoProfile) {
                p.quality = id - Profile;
            } else if ((id == Original || id == FullHD) && videoModes && view) {
                p.nativeVideo = id == Original;
            } else if (id >= Fps15 && id <= Fps60) {
                p.frameRate = rates[id - Fps15];
            } else {
                return;
            }
            if (p.quality != previousQuality || p.frameRate != previousRate ||
                p.nativeVideo != previousNative)
                emit({12, p.nativeVideo, p.frameRate, p.quality});
        } else {
            if (id == FitView || id == NativeView || id == ResetDisplay) {
                if (id == ResetDisplay)
                    sharpness = 2;
                zoomTo(id == NativeView ? 1000 : 0);
            } else if (id == Smaller || id == Larger) {
                stepZoom(id == Larger ? 1 : -1);
            } else if (id >= SharpLevel && id < SharpLevel + 4 && !pixelPerfect()) {
                sharpness = id - SharpLevel;
                layout();
                noteSettings();
            }
        }
        InvalidateRect(dock, nullptr, FALSE);
        return;
    }
    menu = 0;
    hover = 0;
    if (id >= Monitor && id < Sound && allow && view != id - Monitor)
        emit({3, id - Monitor});
    if (id == Expand)
        fullscreen();
    if (id == Pin) {
        pinned = !pinned;
        noteSettings();
    }
    if (id == Collapse) {
        pinned = false;
        collapsed = true;
        noteSettings();
    }
    if (id == Disconnect || id == Close)
        running = false;
    if (id == Minimize)
        ShowWindow(window, SW_MINIMIZE);
    if (id == Maximize)
        ShowWindow(window, IsZoomed(window) ? SW_RESTORE : SW_MAXIMIZE);
    positionDock();
}
void leave(HWND hwnd) {
    TRACKMOUSEEVENT e{sizeof(e), TME_LEAVE, hwnd, 0};
    TrackMouseEvent(&e);
}
LRESULT CALLBACK dockProc(HWND hwnd, UINT m, WPARAM wp, LPARAM lp) {
    if (m == WM_PAINT) {
        RECT r;
        GetClientRect(hwnd, &r);
        paint(hwnd, r.bottom, drawDock);
        return 0;
    }
    if (m == WM_MOUSELEAVE) {
        hover = 0;
        InvalidateRect(hwnd, nullptr, FALSE);
        return 0;
    }
    if (m == WM_CAPTURECHANGED)
        adjustingVolume = false;
    if (adjustingVolume && (m == WM_MOUSEMOVE || m == WM_LBUTTONUP)) {
        if (menu == Sound)
            setVolume(MulDiv(dip(GET_X_LPARAM(lp)) - popupX - 47, 100, 114));
        if (m == WM_LBUTTONUP)
            ReleaseCapture();
        return 0;
    }
    if (m == WM_MOUSEMOVE) {
        leaveImage();
        bool was = collapsed;
        reveal();
        leave(hwnd);
        int id = was ? 0 : hitDock(dip(GET_X_LPARAM(lp)), dip(GET_Y_LPARAM(lp)));
        if (id != hover) {
            hover = id;
            InvalidateRect(hwnd, nullptr, FALSE);
        }
        return 0;
    }
    if (m == WM_LBUTTONDOWN) {
        int x = dip(GET_X_LPARAM(lp));
        int id = hitDock(x, dip(GET_Y_LPARAM(lp)));
        if (id == Gain) {
            emit({4});
            SetFocus(window);
            SetCapture(hwnd);
            adjustingVolume = true;
            setVolume(MulDiv(x - popupX - 47, 100, 114));
        } else {
            action(id);
        }
        return 0;
    }
    if (m == WM_MOUSEWHEEL || m == WM_MOUSEHWHEEL)
        return 0;
    return DefWindowProcW(hwnd, m, wp, lp);
}
LRESULT CALLBACK viewportProc(HWND hwnd, UINT m, WPARAM wp, LPARAM lp) {
    if (m == WM_NCHITTEST) {
        LRESULT result = DefWindowProcW(hwnd, m, wp, lp);
        return result == HTCLIENT ? HTTRANSPARENT : result;
    }
    if (m == WM_HSCROLL || m == WM_VSCROLL) {
        bool x = m == WM_HSCROLL;
        SCROLLINFO s{sizeof(s), SIF_ALL};
        GetScrollInfo(hwnd, x ? SB_HORZ : SB_VERT, &s);
        int &pos = x ? panX : panY;
        switch (LOWORD(wp)) {
        case SB_LINEUP:
            pos -= 32;
            break;
        case SB_LINEDOWN:
            pos += 32;
            break;
        case SB_PAGEUP:
            pos -= int(s.nPage);
            break;
        case SB_PAGEDOWN:
            pos += int(s.nPage);
            break;
        case SB_THUMBTRACK:
        case SB_THUMBPOSITION:
            pos = s.nTrackPos;
            break;
        case SB_TOP:
            pos = 0;
            break;
        case SB_BOTTOM:
            pos = s.nMax;
            break;
        }
        layout();
        return 0;
    }
    return DefWindowProcW(hwnd, m, wp, lp);
}
} // namespace chrome
