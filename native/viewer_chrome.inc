// Win32 controls on the viewer's UI thread. Coordinates for painting and
// hit-testing are expressed in DIPs. The canvas and pan offsets use pixels.
namespace chrome {
using namespace Gdiplus;
constexpr DWORD Surface = 0xff182231, Bar = 0xff101824, Light = 0xffedf3fe, Muted = 0xffadbbcf,
                Accent = 0xff396ef3, Hover = 0xff2d3b50, Line = 0xff354359, Green = 0xff51dbb0,
                Red = 0xffff8f90;
enum {
    Monitor = 100,
    Zoom = 200,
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
    Profile = 300
};
struct Tool {
    int id, x, width;
    std::wstring name;
};
std::vector<Tool> tools;
constexpr const wchar_t *names[] = {L"流畅", L"标准", L"高清", L"极清"};
constexpr const wchar_t *rates[] = {L"15 fps    4 Mbps", L"30 fps    8 Mbps", L"30 fps   16 Mbps",
                                    L"30 fps   30 Mbps"};
int count = 0, view = 1, quality = 2, selected = 0, hover = 0, titleHover = 0, menu = 0, barWidth = 0,
    popupX = 0;
int fps = 0, rtt = 0, panX = 0, panY = 0;
uint32_t bitrate = 0;
bool dual = false, pinned = false, collapsed = false, actual = false, busy = false;
bool autoScale = true;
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
void title(Graphics &g, int width) {
    g.Clear(Color(Bar));
    roundRect(g, Accent, 13, 8, 24, 24, 6);
    glyph(g, Monitor + 1, 25, 19, Light);
    label(g, L"mini-remote", 44, 0, 115, 40, Light, 15, true);
    SolidBrush dot{Color(allow ? Green : Muted)};
    g.FillEllipse(&dot, 158, 17, 7, 7);
    auto target = allow ? (L"显示器 " + std::to_wstring(selected)) : std::wstring(L"连接中");
    label(g, target, 171, 0, 95, 40, Muted);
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
int options() { return menu == Preset ? 4 : count + (dual ? 1 : 0); }
int optionId(int i) { return menu == Preset ? Profile + i : Monitor + (i < count ? i + 1 : 0); }
std::wstring displayName(int id) { return id ? L"显示器 " + std::to_wstring(id) : L"双屏并排"; }
int hitDock(int x, int y) {
    if (collapsed)
        return Show;
    if (y >= 7 && y < 43)
        for (auto &t : tools)
            if (x >= t.x && x < t.x + t.width)
                return t.id;
    if (menu && x >= popupX && x < popupX + 222 && y >= 62 && y < 62 + options() * 36)
        return optionId((y - 62) / 36);
    return 0;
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
        bool enabled = (t.id == Zoom && pixelPerfect()) || (t.id == Pin && pinned);
        if (current || hover == t.id || enabled)
            roundRect(g, current ? Accent : (enabled ? 0xff254577 : Hover), t.x, 7, t.width, 36, 8);
        DWORD color = t.id == Disconnect ? Red : (enabled ? 0xff9dccff : Light);
        glyph(g, t.id, t.x + (t.name.empty() ? t.width / 2 : 18), 25, color);
        if (!t.name.empty())
            label(g, t.name, t.x + 32, 7, t.width - 34, 36, color, 13);
        if (t.id == Preset || t.id == More) {
            int x = t.x + t.width - 15;
            Pen p(Color(color), 1.4f);
            g.DrawLine(&p, x - 4, 23, x, 27);
            g.DrawLine(&p, x, 27, x + 4, 23);
        }
        prev = t.x + t.width;
    }
    if (menu) {
        for (int i = 0; i < options(); ++i) {
            int id = optionId(i), y = 62 + i * 36;
            bool active = menu == Preset ? i == quality : id == Monitor + view;
            if (active || hover == id)
                roundRect(g, active ? 0xff244779 : Hover, popupX + 6, y, 210, 34, 6);
            label(g, menu == Preset ? names[i] : displayName(id - Monitor), popupX + 18, y, 90, 34,
                  active ? 0xffacd2ff : Light, 13, true);
            if (menu == Preset)
                label(g, rates[i], popupX + 77, y, 137, 34, Muted, 12);
        }
    }
}
void positionDock() {
    RECT r;
    GetClientRect(window, &r);
    if (!dock || !r.right || IsIconic(window))
        return;
    bool compact = dip(r.right) < 824;
    tools.clear();
    int x = 8;
    auto add = [&](int id, int width, std::wstring text = L"") {
        tools.push_back({id, x, width, text});
        if (id == menu)
            popupX = x;
        x += width + 2;
    };
    if (count <= 2 && !compact) {
        for (int i = 1; i <= count; ++i)
            add(Monitor + i, 94, displayName(i));
        if (dual)
            add(Monitor, 98, displayName(0));
    } else
        add(More, 128, displayName(view));
    x += 14;
    add(Preset, 90, names[quality]);
    add(Zoom, compact ? 82 : 98, (actual || (autoScale && pixelPerfect())) ? L"适应" : L"原大");
    add(Expand, compact ? 38 : 76, compact ? L"" : full ? L"还原" : L"全屏");
    x += 14;
    add(Pin, 38);
    add(Collapse, 34);
    x += 14;
    add(Disconnect, compact ? 40 : 76, compact ? L"" : L"断开");
    barWidth = x + 6;
    popupX = std::clamp(popupX, 0, barWidth - 222);
    int width = px(collapsed ? 62 : barWidth), height = px(collapsed ? 12
                                                           : menu    ? 68 + 36 * options()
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
void layout() {
    if (!viewport || !canvas || busy || IsIconic(window))
        return;
    busy = true;
    RECT r;
    GetClientRect(window, &r);
    int ww = std::max(1L, r.right), hh = std::max(1L, r.bottom - top());
    SetWindowPos(viewport, HWND_BOTTOM, 0, top(), ww, hh, SWP_NOACTIVATE);
    bool sx = false, sy = false;
    if (actual) {
        int sw = GetSystemMetricsForDpi(SM_CXVSCROLL, dpi),
            sh = GetSystemMetricsForDpi(SM_CYHSCROLL, dpi);
        for (int i = 0; i < 2; i++) {
            sx = layoutWidth > ww - (sy ? sw : 0);
            sy = layoutHeight > hh - (sx ? sh : 0);
        }
    }
    ShowScrollBar(viewport, SB_HORZ, sx);
    ShowScrollBar(viewport, SB_VERT, sy);
    RECT v;
    GetClientRect(viewport, &v);
    int vw = std::max(1L, v.right), vh = std::max(1L, v.bottom);
    double factor = actual ? 1. : std::min(double(vw) / layoutWidth, double(vh) / layoutHeight);
    if (autoScale)
        factor = std::min(1., factor);
    int width = std::max(1, int(layoutWidth * factor)), height = std::max(1, int(layoutHeight * factor));
    shownWidth = width;
    shownHeight = height;
    auto scroll = [&](int axis, int size, int page, int &pos) {
        pos = std::clamp(pos, 0, std::max(0, size - page));
        SCROLLINFO si{sizeof(si), SIF_RANGE | SIF_PAGE | SIF_POS, 0, size - 1, UINT(page), pos};
        if (size > page)
            SetScrollInfo(viewport, axis, &si, TRUE);
    };
    scroll(SB_HORZ, width, vw, panX);
    scroll(SB_VERT, height, vh, panY);
    int x = std::max(0, (vw - width) / 2) - panX, y = std::max(0, (vh - height) / 2) - panY;
    area = {x, y + top(), x + width, y + top() + height};
    MoveWindow(canvas, x, y, width, height, TRUE);
    positionDock();
    redrawTitle();
    busy = false;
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
void action(int id) {
    if (!id)
        return;
    reveal();
    emit({4});
    SetFocus(window);
    if (id == Preset || id == More) {
        menu = menu == id ? 0 : id;
        positionDock();
        return;
    }
    menu = 0;
    hover = 0;
    if (id >= Monitor && id < Zoom && allow && view != id - Monitor)
        emit({3, id - Monitor});
    if (id >= Profile && id < Profile + 4 && allow && id - Profile != quality)
        emit({7, id - Profile});
    if (id == Zoom) {
        actual = !(actual || (autoScale && pixelPerfect()));
        autoScale = false;
        panX = actual && view == 0 && selected == 2 ? layoutWidth / 2 : 0;
        panY = 0;
        layout();
        emit({8, pixelPerfect(), shownWidth, shownHeight});
    }
    if (id == Expand)
        fullscreen();
    if (id == Pin)
        pinned = !pinned;
    if (id == Collapse) {
        pinned = false;
        collapsed = true;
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
        action(hitDock(dip(GET_X_LPARAM(lp)), dip(GET_Y_LPARAM(lp))));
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
