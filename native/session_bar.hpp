#pragma once
#include <windows.h>
#include <windowsx.h>
#include <gdiplus.h>
#include <algorithm>
#include <atomic>
#include <string>
#include <thread>
#include <vector>

// Owned by the per-session host process. Only the bar thread touches its UI state.
namespace session_bar {
using namespace Gdiplus;
using Disconnect = void (*)(uint64_t);
constexpr UINT Add = WM_APP + 1, Connected = WM_APP + 2, Remove = WM_APP + 3, AddRelay = WM_APP + 4;
constexpr auto Prefs = L"Software\\mini-remote";
std::atomic<bool> stopped{false};
std::atomic<unsigned> layoutGeneration{0};
// Hardware activity stays on the console desktop (including Winlogon).
// Only a priority flag crosses the service pipe, never raw input data.
constexpr DWORD InjectedTag = 0x4d52494e;
std::atomic<ULONGLONG> localUntil{0};
std::atomic<bool> paused{false}, physicalDrag{false};
std::atomic<uint64_t> operatorId{0};
inline unsigned priority(ULONGLONG now) {
    return ((now < localUntil.load() || physicalDrag) ? 1u : 0u) | (paused ? 2u : 0u);
}
struct Activity {
    LONG x = 0, y = 0, ax = 0, ay = 0;
    ULONGLONG start = 0;
    unsigned buttons = 0;
    bool absolute = false;
    void observe(const RAWINPUT &raw, ULONGLONG now) {
        if (!raw.header.hDevice)
            return;
        if (raw.header.dwType == RIM_TYPEKEYBOARD) {
            if (raw.data.keyboard.ExtraInformation != InjectedTag)
                localUntil = now + 3000;
            return;
        }
        if (raw.header.dwType != RIM_TYPEMOUSE)
            return;
        const auto &m = raw.data.mouse;
        if (m.ulExtraInformation == InjectedTag)
            return;
        unsigned f = m.usButtonFlags;
        if (f) {
            buttons = (buttons | (f & 0x155u)) & ~((f >> 1) & 0x155u);
            physicalDrag = buttons != 0;
            localUntil = now + 3000;
        }
        LONG dx = m.lLastX, dy = m.lLastY;
        if (m.usFlags & MOUSE_MOVE_ABSOLUTE) {
            dx = absolute ? MulDiv(m.lLastX - ax, GetSystemMetrics(SM_CXVIRTUALSCREEN), 65535) : 0;
            dy = absolute ? MulDiv(m.lLastY - ay, GetSystemMetrics(SM_CYVIRTUALSCREEN), 65535) : 0;
            ax = m.lLastX;
            ay = m.lLastY;
            absolute = true;
        }
        if (now - start > 160) {
            x = y = 0;
            start = now;
        }
        x += std::clamp<LONG>(dx, -32, 32);
        y += std::clamp<LONG>(dy, -32, 32);
        if (abs(x) + abs(y) >= 6) {
            localUntil = now + 3000;
            start = now;
            x = y = 0;
        }
    }
};
inline void observeDevices(HWND target) {
    const DWORD flags = target ? RIDEV_INPUTSINK | RIDEV_DEVNOTIFY : RIDEV_REMOVE;
    RAWINPUTDEVICE devices[] = {{1, 2, flags, target}, {1, 6, flags, target}};
    RegisterRawInputDevices(devices, ARRAYSIZE(devices), sizeof(RAWINPUTDEVICE));
}
HWND window;
struct Row {
    uint64_t id;
    std::wstring ip;
    ULONGLONG start = 0;
    bool closing = false;
};

struct Drawer {
    Activity activity;
    bool viewOnly = false;
    std::vector<Row> rows;
    Disconnect disconnect;
    bool right = true, open = true, inside = false, dragging = false;
    int offset = 400, first = 0;
    ULONGLONG deadline = 0, nextTick = 0, fadeStart = 0;
    POINT press{}, origin{};
    float scale = 1;
    static constexpr int Header = 37, Step = 36, Width = 346, TabWidth = 30, Limit = 5;
    static constexpr uint64_t Handle = UINT64_MAX, All = Handle - 1, Page = Handle - 2;
    static constexpr uint64_t Reclaim = Handle - 3, Pause = Handle - 4;
    uint64_t pressed = 0;
    int visible() const { return std::min(Limit, int(rows.size())); }
    int width() const {
        // A click intended for the tab may arrive just after hover expansion.
        // Keep the right-aligned disconnect buttons outside the old tab strip.
        return open ? Width + (right ? TabWidth : 0) : TabWidth;
    }
    int height() const {
        return open ? Header + visible() * Step + (rows.size() > 1 ? 45 : 7)
                    : (rows.size() > 1 ? 105 : 84);
    }
    void paint(Graphics &g) const {
        g.ScaleTransform(scale, scale);
        g.SetSmoothingMode(SmoothingModeAntiAlias);
        g.SetTextRenderingHint(TextRenderingHintAntiAliasGridFit);
        const int w = width(), h = height();
        const auto elapsed = GetTickCount64() - fadeStart;
        const BYTE alpha = open ? 255 : elapsed >= 150 ? 140 : BYTE(255 - 115 * elapsed / 150);
        SolidBrush bg(Color(alpha, 24, 42, 68)), red(Color(255, 103, 101)), white(Color(255, 255, 255));
        SolidBrush action(Color(196, 47, 67)), muted(Color(85, 100, 122)), blue(Color(192, 212, 240));
        Pen line(Color(75, 99, 125));
        auto box = [&](int x, int y, int width, int high, int r, SolidBrush &brush) {
            GraphicsPath path;
            int d = 2 * r;
            path.AddArc(x, y, d, d, 180, 90);
            path.AddArc(x + width - d, y, d, d, 270, 90);
            path.AddArc(x + width - d, y + high - d, d, d, 0, 90);
            path.AddArc(x, y + high - d, d, d, 90, 90);
            path.CloseFigure();
            g.FillPath(&brush, &path);
        };
        box(right ? 0 : -10, 0, w + 10, h, 10, bg);
        Font ui(L"Microsoft YaHei UI", 14, FontStyleBold, UnitPixel);
        Font digits(L"Consolas", 15, FontStyleRegular, UnitPixel);
        StringFormat format;
        format.SetLineAlignment(StringAlignmentCenter);
        format.SetAlignment(StringAlignmentCenter);
        format.SetFormatFlags(StringFormatFlagsNoWrap);
        auto label = [&](std::wstring text, int x, int y, int width, Font &font, SolidBrush &brush) {
            g.DrawString(text.c_str(), -1, &font, RectF(float(x), float(y - 13), float(width), 26),
                         &format, &brush);
        };
        int cx = open ? w - 18 : 15, cy = open ? 18 : h - 12, dir = open == right ? 3 : -3;
        Pen arrow(Color(255, 255, 255), 1.7f);
        g.DrawLine(&arrow, cx - dir, cy - 5, cx + dir, cy);
        g.DrawLine(&arrow, cx + dir, cy, cx - dir, cy + 5);
        if (!open) {
            g.FillEllipse(&red, 10, 8, 10, 10);
            label(viewOnly ? L"观" : L"被", 0, 32, 30, ui, white);
            label(viewOnly ? L"看" : L"控", 0, 52, 30, ui, white);
            if (rows.size() > 1)
                label(std::to_wstring(rows.size()), 0, 73, 30, ui, white);
            return;
        }
        g.FillEllipse(&red, 12, 13, 11, 11);
        bool live = std::any_of(rows.begin(), rows.end(), [](auto &r) { return r.start != 0; });
        label(live ? (viewOnly ? L"仅观看" : paused ? L"已暂停" :
                      priority(GetTickCount64()) ? L"本机操作" : L"远程控制中") : L"正在连接",
              27, 18, 80, ui, white);
        if (!viewOnly) {
            box(119, 5, 88, 26, 5, muted);
            label(L"收回控制", 119, 18, 88, ui, white);
            box(216, 5, 96, 26, 5, paused ? action : muted);
            label(paused ? L"恢复控制" : L"暂停控制", 216, 18, 96, ui, white);
        }
        for (int i = 0; i < visible(); ++i) {
            auto &r = rows[first + i];
            int y = Header + i * Step + Step / 2;
            label(r.ip, 5, y, 137, digits, white);
            wchar_t time[32] = L"连接中";
            if (r.start) {
                auto t = (GetTickCount64() - r.start) / 1000;
                swprintf_s(time, L"%02llu:%02llu:%02llu", t / 3600, t / 60 % 60, t % 60);
            }
            if (!viewOnly && r.id == operatorId && !priority(GetTickCount64()))
                label(L"操作中", 144, y, 94, ui, white);
            else
                label(time, 144, y, 94, r.start ? digits : ui, blue);
            box(246, y - 14, 89, 28, 5, r.closing ? muted : action);
            label(r.closing ? L"正在断开" : L"断开连接", 246, y, 89, ui, white);
        }
        if (rows.size() > 1) {
            g.DrawLine(&line, 11, h - 43, w - 11, h - 43);
            g.DrawRectangle(&line, 246, h - 36, 89, 28);
            label(L"断开全部", 246, h - 22, 89, ui, white);
            if (rows.size() > Limit) {
                label(std::to_wstring(first + 1) + L"–" + std::to_wstring(first + Limit) + L" / " +
                          std::to_wstring(rows.size()) + L"  换页 ›",
                      8, h - 22, 160, ui, blue);
            }
        }
    }
    static RECT workArea() {
        RECT area{};
        SystemParametersInfoW(SPI_GETWORKAREA, 0, &area, 0);
        return area;
    }
    bool render(HWND win) {
        if (rows.empty())
            return false;
        scale = GetDpiForWindow(win) / 96.f;
        SIZE size{LONG(width() * scale + .5f), LONG(height() * scale + .5f)};
        RECT area = workArea();
        POINT pos{right ? area.right - size.cx : area.left,
                  std::max(area.top, std::min(area.bottom - size.cy,
                                              area.top + (area.bottom - area.top) * offset / 1000))};
        BITMAPINFO info{};
        info.bmiHeader = {sizeof(BITMAPINFOHEADER), size.cx, -size.cy, 1, 32, BI_RGB};
        HDC dc = CreateCompatibleDC(nullptr);
        void *bits = nullptr;
        HBITMAP surface = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &bits, nullptr, 0);
        bool ok = false;
        if (surface && dc) {
            {
                Bitmap pixels(size.cx, size.cy, size.cx * 4, PixelFormat32bppPARGB,
                              static_cast<BYTE *>(bits));
                Graphics g(&pixels);
                g.Clear(Color(0, 0, 0, 0));
                paint(g);
            }
            auto old = SelectObject(dc, surface);
            POINT zero{};
            BLENDFUNCTION blend{AC_SRC_OVER, 0, 255, AC_SRC_ALPHA};
            ok = UpdateLayeredWindow(win, nullptr, &pos, &size, dc, &zero, 0, &blend, ULW_ALPHA);
            SelectObject(dc, old);
        }
        DeleteObject(surface);
        DeleteDC(dc);
        nextTick = GetTickCount64() + 1000;
        return ok;
    }
    uint64_t hit(int x, int y) const {
        if (x < 0 || y < 0 || x >= width() || y >= height())
            return 0;
        if (open && !viewOnly && y >= 5 && y < 31) {
            if (x >= 119 && x < 207) return Reclaim;
            if (x >= 216 && x < 312) return Pause;
        }
        if (!open || y < Header)
            return Handle;
        int i = (y - Header) / Step;
        if (i >= visible()) {
            if (rows.size() > Limit && x < 170)
                return Page;
            return rows.size() > 1 && y >= height() - 36 && y < height() - 8 && x >= 246 && x < 335 ? All
                                                                                                    : 0;
        }
        auto &r = rows[first + i];
        return !r.closing && x >= 246 && x < 335 && (y - Header) % Step >= 4 && (y - Header) % Step < 32
                   ? r.id
                   : 0;
    }
    void page(int index) { first = std::clamp(index, 0, int(rows.size()) - visible()); }
    void toggle(bool expand, int delay) {
        open = expand;
        inside = expand;
        fadeStart = GetTickCount64();
        deadline = fadeStart + delay;
    }
    void load() {
        DWORD pref = 400, bytes = sizeof(pref);
        if (RegGetValueW(HKEY_CURRENT_USER, Prefs, L"SessionBar", RRF_RT_REG_DWORD, nullptr, &pref,
                         &bytes) == ERROR_SUCCESS) {
            right = !(pref & 0x10000);
            offset = std::min(1000, int(LOWORD(pref)));
        }
    }
    void snap(POINT p, RECT rect) {
        auto area = workArea();
        right = p.x >= (area.left + area.right) / 2;
        offset = std::clamp(MulDiv(rect.top - area.top, 1000, area.bottom - area.top), 0, 1000);
        DWORD pref = offset | (right ? 0 : 0x10000);
        RegSetKeyValueW(HKEY_CURRENT_USER, Prefs, L"SessionBar", REG_DWORD, &pref, sizeof(pref));
    }
};

LRESULT CALLBACK proc(HWND win, UINT msg, WPARAM wp, LPARAM lp) {
    auto d = reinterpret_cast<Drawer *>(GetWindowLongPtrW(win, GWLP_USERDATA));
    if (msg == WM_CREATE) {
        d = static_cast<Drawer *>(reinterpret_cast<CREATESTRUCTW *>(lp)->lpCreateParams);
        SetWindowLongPtrW(win, GWLP_USERDATA, LONG_PTR(d));
        d->load();
        return SetTimer(win, 1, 75, nullptr) ? 0 : -1;
    }
    if (!d)
        return DefWindowProcW(win, msg, wp, lp);
    if (msg == WM_INPUT) {
        RAWINPUT raw{};
        UINT n = sizeof(raw);
        if (!d->rows.empty() && !d->viewOnly) {
            const UINT bytes = GetRawInputData(reinterpret_cast<HRAWINPUT>(lp), RID_INPUT, &raw,
                                               &n, sizeof(RAWINPUTHEADER));
            // RAWKEYBOARD is smaller than RAWMOUSE in the RAWINPUT union.
            if (bytes != UINT(-1) && bytes >= sizeof(RAWINPUTHEADER) && bytes == raw.header.dwSize)
                d->activity.observe(raw, GetTickCount64());
        }
        return DefWindowProcW(win, msg, wp, lp);
    }
    if (msg == WM_INPUT_DEVICE_CHANGE && wp == GIDC_REMOVAL) {
        d->activity = {};
        physicalDrag = false;
        return 0;
    }
    POINT cursor{};
    GetCursorPos(&cursor);
    RECT rect{};
    GetWindowRect(win, &rect);
    auto now = GetTickCount64();
    auto hit = [&] { return d->hit(int(GET_X_LPARAM(lp) / d->scale), int(GET_Y_LPARAM(lp) / d->scale)); };
    switch (msg) {
    case Add:
    case AddRelay: {
        if (d->rows.empty() && !d->viewOnly)
            observeDevices(win);
        wchar_t ip[20];
        unsigned a = unsigned(lp);
        swprintf_s(ip, L"%u.%u.%u.%u", a >> 24, (a >> 16) & 255, (a >> 8) & 255, a & 255);
        d->rows.push_back({wp, msg == AddRelay ? L"中继 · #" + std::to_wstring(wp) : std::wstring(ip)});
        d->page(int(d->rows.size()));
        d->toggle(true, 3000);
        if (!d->render(win))
            return FALSE;
        ShowWindow(win, SW_SHOWNOACTIVATE);
        return TRUE;
    }
    case Connected:
    case Remove:
        for (auto i = d->rows.begin(); i != d->rows.end(); ++i) {
            if (i->id != wp)
                continue;
            if (msg == Connected)
                i->start = now;
            else
                d->rows.erase(i);
            if (d->rows.empty()) {
                if (!d->viewOnly) {
                    observeDevices(nullptr);
                    d->activity = {};
                    physicalDrag = false;
                    operatorId = 0;
                }
                ShowWindow(win, SW_HIDE);
            }
            d->page(d->first);
            break;
        }
        break;
    case WM_TIMER: {
        if (d->pressed || d->rows.empty())
            return 0;
        bool inside = PtInRect(&rect, cursor);
        if (inside != d->inside) {
            d->inside = inside;
            d->deadline = std::max(d->deadline, now + (inside ? 300 : 1000));
        }
        if (inside != d->open && now >= d->deadline)
            d->toggle(inside, 0);
        else if (d->open ? now < d->nextTick : !d->fadeStart)
            return 0;
        if (!d->open && now - d->fadeStart >= 150)
            d->fadeStart = 0;
        break;
    }
    case WM_MOUSEWHEEL:
        if (!d->open)
            return 0;
        d->page(d->first + (GET_WHEEL_DELTA_WPARAM(wp) > 0 ? -1 : 1));
        break;
    case WM_LBUTTONDOWN:
        d->pressed = hit();
        d->press = cursor;
        d->origin = {rect.left, rect.top};
        if (d->pressed)
            SetCapture(win);
        return 0;
    case WM_MOUSEMOVE:
        if (d->pressed == Drawer::Handle && (wp & MK_LBUTTON)) {
            int dx = cursor.x - d->press.x, dy = cursor.y - d->press.y;
            if (d->dragging || abs(dx) + abs(dy) > 4) {
                d->dragging = true;
                SetWindowPos(win, nullptr, d->origin.x + dx, d->origin.y + dy, 0, 0,
                             SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
            }
        }
        return 0;
    case WM_CAPTURECHANGED:
        d->pressed = 0;
        d->dragging = false;
        break;
    case WM_LBUTTONUP: {
        uint64_t target = d->pressed;
        bool moved = d->dragging;
        d->pressed = 0;
        d->dragging = false;
        ReleaseCapture();
        if (moved)
            d->snap(cursor, rect);
        else if (target && target == hit()) {
            if (target == Drawer::All)
                return SendMessageW(win, WM_CLOSE, 0, 0);
            if (target == Drawer::Handle)
                d->toggle(!d->open, 1000);
            else if (target == Drawer::Reclaim)
                localUntil = now + 3000;
            else if (target == Drawer::Pause) {
                localUntil = now + 3000;
                paused = !paused;
            }
            else if (target == Drawer::Page)
                d->page(d->first + Drawer::Limit >= int(d->rows.size()) ? 0 : d->first + Drawer::Limit);
            else
                for (auto &r : d->rows)
                    if (r.id == target) {
                        r.closing = true;
                        d->disconnect(r.id);
                    }
        }
        break;
    }
    case WM_DISPLAYCHANGE:
    case WM_SETTINGCHANGE:
        ++layoutGeneration;
        break;
    case WM_CLOSE:
        stopped = true;
        DestroyWindow(win);
        return 0;
    case WM_DESTROY:
        stopped = true;
        PostQuitMessage(0);
        return 0;
    default:
        return DefWindowProcW(win, msg, wp, lp);
    }
    if (!d->rows.empty() && !d->render(win))
        stopped = true;
    return 0;
}
} // namespace session_bar

extern "C" unsigned win_bar_priority(uint64_t owner) {
    session_bar::operatorId = owner;
    return session_bar::priority(GetTickCount64());
}

extern "C" unsigned win_layout_generation() {
    return session_bar::layoutGeneration.load();
}

extern "C" bool win_bar(uint64_t id, uint32_t ip, session_bar::Disconnect disconnect, bool viewOnly,
                        bool relayed) {
    using namespace session_bar;
    if (!window) {
        HANDLE ready = CreateEventW(nullptr, TRUE, FALSE, nullptr);
        if (!ready)
            return false;
        std::thread([ready, disconnect, viewOnly] {
#ifdef MR_DESKTOP_AGENT
            if (!bindIndicatorThread()) {
                SetEvent(ready);
                return;
            }
#endif
            SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            Gdiplus::GdiplusStartupInput input;
            ULONG_PTR token = 0;
            Drawer drawer{};
            drawer.viewOnly = viewOnly;
            drawer.disconnect = disconnect;
            WNDCLASSW wc{};
            wc.hInstance = GetModuleHandleW(nullptr);
            wc.lpszClassName = L"MiniRemoteLive";
            wc.lpfnWndProc = proc;
            wc.hCursor = LoadCursorW(nullptr, MAKEINTRESOURCEW(32649));
            if (Gdiplus::GdiplusStartup(&token, &input, nullptr) == Gdiplus::Ok && RegisterClassW(&wc)) {
                window =
                    CreateWindowExW(WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
                                    wc.lpszClassName, L"mini-remote · 远程控制", WS_POPUP, 0, 0, 1, 1,
                                    nullptr, nullptr, wc.hInstance, &drawer);
            }
            SetEvent(ready);
            MSG msg{};
            while (window && GetMessageW(&msg, nullptr, 0, 0) > 0) {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            stopped = true;
            if (token)
                Gdiplus::GdiplusShutdown(token);
        }).detach();
        WaitForSingleObject(ready, INFINITE);
        CloseHandle(ready);
    }
    return window && !stopped && SendMessageW(window, relayed ? AddRelay : Add, WPARAM(id), ip);
}
extern "C" void win_bar_update(uint64_t id, bool connected) {
    using namespace session_bar;
    PostMessageW(window, connected ? Connected : Remove, WPARAM(id), 0);
}
