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
    Zoom = 200,
    Sound,
    Preset,
    Sharpen,
    Expand,
    Pin,
    Disconnect,
    Collapse,
    Minimize,
    Maximize,
    Close,
    Show,
    More,
    Profile = 300,
    NativeVideo = 304,
    FastVideo,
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
constexpr const wchar_t *zoomNames[] = {L"适应窗口", L"原始比例", L"缩小", L"放大"};
constexpr const wchar_t *zoomHints[] = {L"Ctrl + 0", L"Ctrl + 1", L"Ctrl + 滚轮 ↓", L"Ctrl + 滚轮 ↑"};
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
    if (id >= Monitor && id < Zoom || id == More) {
        g.DrawRectangle(&p, -8, -6, 16, 11);
        l(0, 5, 0, 8);
        l(-4, 8, 4, 8);
        if (id == Monitor)
            l(0, -6, 0, 5);
    } else
        switch (id) {
        case Zoom:
            g.DrawEllipse(&p, -7, -7, 11, 11);
            l(3, 3, 8, 8);
            l(-4, -1, 1, -1);
            if (!pixelPerfect())
                l(-1, -4, -1, 1);
            break;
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
        case Sharpen:
            l(0, -8, 8, 0);
            l(8, 0, 0, 8);
            l(0, 8, -8, 0);
            l(-8, 0, 0, -8);
            l(0, -5, 0, 5);
            l(3, -1, 3, 1);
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
int options() {
    if (menu == Sound)
        return 5;
    if (menu == Preset && videoModes && view != 0)
        return 6;
    return menu == More ? count + (dual ? 1 : 0) : 4;
}
int rowStep() {
    // Fit the two additional video controls in a minimum-height window.
    return menu == Preset && options() > 4 ? 30 : 36;
}
int optionId(int i) {
    if (menu == Sound)
        return i == 0 ? 0 : Gain + i - 1;
    if (menu == Zoom)
        return FitView + i;
    if (menu == Sharpen)
        return SharpLevel + i;
    return menu == Preset ? Profile + i : Monitor + (i < count ? i + 1 : 0);
}
std::wstring displayName(int id) { return id ? L"显示器 " + std::to_wstring(id) : L"双屏并排"; }
int hitDock(int x, int y) {
    if (collapsed)
        return Show;
    if (y >= 7 && y < 43)
        for (auto &t : tools)
            if (x >= t.x && x < t.x + t.width)
                return t.id;
    if (menu == Sound && y >= 98 && y < 134) {
        if (x >= popupX && x < popupX + 40)
            return Mute;
        return x >= popupX + 40 && x < popupX + 169 ? Gain : 0;
    }
    if (menu && x >= popupX && x < popupX + 222 && y >= 62 && y < 62 + options() * rowStep())
        return optionId((y - 62) / rowStep());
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
    int prev = 8;
    for (auto &t : tools) {
        if (t.x - prev >= 12) {
            Pen pen{Color(Line)};
            g.DrawLine(&pen, t.x - 8, 13, t.x - 8, 37);
        }
        bool current = t.id == Monitor + view || t.id == More || t.id == menu;
        bool enabled = (t.id == Zoom && zoomPermille != 0) || (t.id == Pin && pinned);
        if (current || hover == t.id || enabled)
            roundRect(g, current ? accent : (enabled ? (accent & 0x30ffffff) : Hover), t.x, 7, t.width, 36, 8);
        DWORD color = t.id == Disconnect ? Red : current ? Bar : (enabled ? accent : Light);
        glyph(g, t.id, t.x + (t.name.empty() ? t.width / 2 : 18), 25, color);
        if (!t.name.empty())
            label(g, t.name, t.x + 32, 7, t.width - 34, 36, color, 13);
        if (t.id == Preset || t.id == More || t.id == Sharpen ||
            ((t.id == Zoom || t.id == Sound) && !t.name.empty())) {
            int x = t.x + t.width - 15;
            Pen p(Color(color), 1.4f);
            g.DrawLine(&p, x - 4, 23, x, 27);
            g.DrawLine(&p, x, 27, x + 4, 23);
        }
        prev = t.x + t.width;
    }
    if (menu == Sound) {
        drawSound(g);
    } else if (menu) {
        for (int i = 0; i < options(); ++i) {
            int id = optionId(i), y = 62 + i * rowStep();
            if (menu == Preset && i >= 4) {
                const bool original = id == NativeVideo;
                const bool on = original ? preferences.nativeVideo : preferences.fps60;
                if (hover == id)
                    roundRect(g, Hover, popupX + 6, y, 210, rowStep() - 2, 6);
                label(g, original ? L"分辨率上限" : L"帧率上限", popupX + 18, y, 92, rowStep() - 2, Light, 13, true);
                const wchar_t *choice = original ? (on ? L"原画 · 最高 4K" : L"1080p")
                                                 : (on ? L"60 fps" : L"30 fps");
                label(g, choice, popupX + 112, y, 101, rowStep() - 2, on ? accent : Muted, 13);
                continue;
            }
            bool active = menu == Sharpen  ? i == sharpness
                          : menu == Zoom   ? (i == 0 && !zoomPermille) || (i == 1 && zoomPermille == 1000)
                          : menu == Preset ? i == quality
                                           : id == Monitor + view;
            if (active || hover == id)
                roundRect(g, active ? (accent & 0x30ffffff) : Hover, popupX + 6, y, 210, rowStep() - 2, 6);
            std::wstring text = menu == Sharpen  ? sharpNames[i]
                                : menu == Zoom   ? zoomNames[i]
                                : menu == Preset ? names[i]
                                                 : displayName(id - Monitor);
            label(g, text, popupX + 18, y, 90, rowStep() - 2, active ? accent : Light, 13, true);
            if (menu == Preset) {
                int hz = i == 0 ? 15 : (videoModes && view && preferences.fps60) ? 60 : 30;
                int mbps = i == 3 ? (layoutWidth == 3840 && layoutHeight == 2160 ? 60 : 30) : (4 << i);
                auto rate = std::to_wstring(hz) + L" fps    " + std::to_wstring(mbps) + L" Mbps";
                label(g, rate, popupX + 77, y, 137, rowStep() - 2, Muted, 12);
            }
            if (menu == Zoom)
                label(g, zoomHints[i], popupX + 108, y, 105, rowStep() - 2, Muted, 12);
            if (menu == Sharpen) {
                constexpr const wchar_t *detail[] = {L"只做缩放", L"轻微增强", L"平衡 · 默认",
                                                     L"强调细节"};
                label(g, pixelPerfect() && active ? L"1:1 时不锐化" : detail[i], popupX + 85, y, 130, rowStep() - 2,
                      Muted, 12);
            }
        }
    }
}
void positionDock() {
    RECT r;
    GetClientRect(window, &r);
    if (!dock || !r.right || IsIconic(window))
        return;
    bool compact = dip(r.right) < 1010, narrow = dip(r.right) < 760;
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
            add(More, narrow ? 96 : 128,
                narrow ? (view ? L"屏 " + std::to_wstring(view) : L"双屏") : displayName(view));
        }
        x += 14;
    }
    add(Preset, narrow ? 80 : 90, names[quality]);
    add(Sharpen, narrow ? 68 : 108,
        narrow ? sharpNames[sharpness] : std::wstring(L"锐化 ") + sharpNames[sharpness]);
    add(Zoom, narrow ? 36 : 100,
        narrow         ? L""
        : zoomPermille ? std::to_wstring((zoomPermille + 5) / 10) + L"%"
                       : L"适应");
    add(Sound, narrow ? 36 : 88, narrow ? L"" : L"声音");
    add(Expand, compact ? 38 : 76, compact ? L"" : full ? L"还原" : L"全屏");
    x += 14;
    add(Pin, 38);
    add(Collapse, 34);
    x += 14;
    add(Disconnect, compact ? 40 : 76, compact ? L"" : L"断开");
    barWidth = x + 6;
    popupX = std::clamp(popupX, 0, barWidth - 222);
    int width = px(collapsed ? 62 : barWidth), height = px(collapsed ? 12
                                                           : menu    ? 68 + rowStep() * options()
                                                                     : 50);
    HRGN bar = CreateRoundRectRgn(0, 0, width + 1, px(collapsed ? 12 : 50) + 1, px(22), px(22));
    if (menu && !collapsed) {
        HRGN sub =
            CreateRoundRectRgn(px(popupX), px(56), px(popupX + 222) + 1, height + 1, px(20), px(20));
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
    allow = LOWORD(a) != 0;
    if (allow)
        selected = LOWORD(a);
    fps = HIWORD(a);
    rtt = LOWORD(b);
    bitrate = uint32_t(uint64_t(b) >> 16);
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
    positionDock();
    redrawTitle();
    busy = false;
}
void noteSettings() { emit({9, zoomPermille, sharpness, pinned}); }
void zoomTo(int value, const POINT *cursor = nullptr) {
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
    if (PtInRect(&area, p))
        emit({1, MulDiv(p.x - area.left, 65535, std::max(1, shownWidth - 1)),
              MulDiv(p.y - area.top, 65535, std::max(1, shownHeight - 1)), 0, 0});
}
// Delay the Ctrl press until the next action distinguishes a local zoom
// gesture from a remote shortcut. Never forward the local key-up either.
void flushCtrl() {
    if (ctrlScan && !ctrlSent && allow) {
        emit({2, ctrlScan, 1});
        ctrlSent = true;
    }
}
bool zoomKey(WPARAM key, LPARAM flags, bool down) {
    if (key == VK_CONTROL) {
        if (down) {
            if (!ctrlScan)
                ctrlScan = int((flags >> 16) & 511);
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
    if (down && (ctrlScan || GetKeyState(VK_CONTROL) < 0) && GetKeyState(VK_MENU) >= 0 &&
        (key == '0' || key == '1' || key == VK_NUMPAD0 || key == VK_NUMPAD1)) {
        localKeys[key] = true;
        ctrlLocal = true;
        ctrlSent = false;
        zoomTo((key == '0' || key == VK_NUMPAD0) ? 0 : 1000);
        return true;
    }
    if (down)
        flushCtrl();
    return false;
}
bool zoomWheel(WPARAM state, LPARAM loc) {
    if (!(GET_KEYSTATE_WPARAM(state) & MK_CONTROL))
        return false;
    POINT p{GET_X_LPARAM(loc), GET_Y_LPARAM(loc)};
    ScreenToClient(window, &p);
    ctrlLocal = true;
    ctrlSent = false;
    wheelCarry += GET_WHEEL_DELTA_WPARAM(state);
    int steps = wheelCarry / WHEEL_DELTA;
    wheelCarry %= WHEEL_DELTA;
    if (steps)
        stepZoom(steps, &p);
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
    reveal();
    emit({4});
    SetFocus(window);
    if (id == Preset || id == More || id == Sharpen || id == Zoom || id == Sound) {
        menu = menu == id ? 0 : id;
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
    menu = 0;
    hover = 0;
    if (id >= Monitor && id < Zoom && allow && view != id - Monitor)
        emit({3, id - Monitor});
    if (id >= Profile && id < Profile + 4 && allow && id - Profile != quality)
        emit({7, id - Profile});
    if (videoModes && view && allow && (id == NativeVideo || id == FastVideo)) {
        auto &choice = id == NativeVideo ? preferences.nativeVideo : preferences.fps60;
        choice = !choice;
        emit({12, preferences.nativeVideo, preferences.fps60});
    }
    if (id >= SharpLevel && id < SharpLevel + 4) {
        sharpness = id - SharpLevel;
        layout();
        noteSettings();
    }
    if (id == FitView || id == NativeView)
        zoomTo(id == FitView ? 0 : 1000);
    if (id == Smaller || id == Larger)
        stepZoom(id == Larger ? 1 : -1);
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
