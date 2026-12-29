// Synthetic sessions on a hidden layered window. No desktop capture or injected input.
#define NOMINMAX
#include <cassert>
#include "../native/session_bar.hpp"

int main() {
    using namespace session_bar;
    {
        Activity state;
        RAWINPUT raw{};
        raw.header.dwType = RIM_TYPEMOUSE;
        raw.data.mouse.lLastX = 30;
        state.observe(raw, 100);
        raw.header.hDevice = reinterpret_cast<HANDLE>(1);
        raw.data.mouse.ulExtraInformation = InjectedTag;
        state.observe(raw, 100);
        assert(!priority(100));
        raw.data.mouse.ulExtraInformation = 0;
        raw.data.mouse.lLastX = 3;
        state.observe(raw, 200);
        assert(!priority(200));
        state.observe(raw, 280);
        assert(priority(3279) && !priority(3280));
        raw.data.mouse.usButtonFlags = RI_MOUSE_LEFT_BUTTON_DOWN;
        state.observe(raw, 4000);
        assert(priority(14000));
        raw.data.mouse.usButtonFlags = RI_MOUSE_LEFT_BUTTON_UP;
        state.observe(raw, 15000);
        assert(!priority(18000));
        raw.header.dwType = RIM_TYPEKEYBOARD;
        raw.data.keyboard.ExtraInformation = InjectedTag;
        state.observe(raw, 18000);
        assert(!priority(18000));
        raw.data.keyboard.ExtraInformation = 0;
        state.observe(raw, 18000);
        assert(priority(18001));
        localUntil = 0;
    }
    GdiplusStartupInput input;
    ULONG_PTR token{};
    assert(GdiplusStartup(&token, &input, nullptr) == Ok);
    {
        static uint64_t disconnected = 0;
        Drawer d{};
        d.disconnect = [](uint64_t id) { disconnected = id; };
        WNDCLASSW wc{};
        wc.lpfnWndProc = proc;
        wc.hInstance = GetModuleHandleW(nullptr);
        wc.lpszClassName = L"MiniRemoteTestDrawer";
        assert(RegisterClassW(&wc));
        HWND win = CreateWindowExW(WS_EX_LAYERED | WS_EX_NOACTIVATE, wc.lpszClassName, L"", WS_POPUP, 0,
                                   0, 1, 1, nullptr, nullptr, wc.hInstance, &d);
        assert(win);
        const unsigned generation = win_layout_generation();
        SendMessageW(win, WM_DISPLAYCHANGE, 32, MAKELPARAM(1920, 1080));
        SendMessageW(win, WM_SETTINGCHANGE, 0, 0);
        assert(win_layout_generation() == generation + 2 && !stopped && !disconnected);
        for (int i = 1; i <= 7; ++i) {
            d.rows.push_back({uint64_t(i), L"192.168.100.200"});
            for (bool right : {false, true}) {
                d.right = right;
                d.toggle(false, 0);
                int tabWidth = d.width();
                d.toggle(true, 0);
                // The old tab strip must remain safe, including after vertical clamping.
                for (int x = 0; x < tabWidth; ++x)
                    for (int y = Drawer::Header; y < d.height(); ++y) {
                        auto target = d.hit(right ? d.width() - tabWidth + x : x, y);
                        assert(target == 0 || target == Drawer::Page);
                    }
            }
        }
        assert(d.render(win));
        assert(d.hit(144, 18) == Drawer::Reclaim && d.hit(254, 18) == Drawer::Pause);
        d.viewOnly = true;
        assert(d.hit(254, 18) == Drawer::Handle);
        d.viewOnly = false;
        const auto clickHeader = [&](int x) {
            auto pt = MAKELPARAM(int(x * d.scale), int(18 * d.scale));
            SendMessageW(win, WM_LBUTTONDOWN, 0, pt);
            SendMessageW(win, WM_LBUTTONUP, 0, pt);
        };
        clickHeader(144);
        assert(win_bar_priority(2) == 1 && operatorId == 2);
        clickHeader(254);
        assert(win_bar_priority(0) == 3);
        localUntil = 0;
        assert(win_bar_priority(0) == 2);
        clickHeader(254);
        assert(win_bar_priority(0) == 1);
        localUntil = 0;
        assert(d.hit(270, 55) == 1 && d.hit(270, 91) == 2);
        assert(d.hit(80, 55) == 0 && d.hit(270, d.height() - 22) == Drawer::All);
        auto first = MAKELPARAM(int(270 * d.scale), int(55 * d.scale));
        SendMessageW(win, WM_LBUTTONDOWN, 0, first);
        SendMessageW(win, Remove, 1, 0);
        SendMessageW(win, WM_LBUTTONUP, 0, first);
        assert(!disconnected);
        SendMessageW(win, WM_LBUTTONDOWN, 0, first);
        SendMessageW(win, WM_LBUTTONUP, 0, first);
        assert(disconnected == 2 && d.rows[0].closing && !stopped);
        d.page(5);
        assert(d.hit(270, 55) == 3 && d.hit(270, 199) == 7);
        d.toggle(false, 0);
        d.fadeStart = 0;
        assert(d.render(win) && d.hit(15, 30) == Drawer::Handle);
        Bitmap pixels(30, 105, PixelFormat32bppPARGB);
        d.scale = 1;
        {
            Graphics g(&pixels);
            d.paint(g);
        }
        Color bg, dot;
        pixels.GetPixel(5, 42, &bg);
        pixels.GetPixel(15, 12, &dot);
        assert(bg.GetA() == 140 && dot.GetA() == 255);
        DestroyWindow(win);
    }
    GdiplusShutdown(token);
}
