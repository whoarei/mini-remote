#pragma once
#include <windows.h>
#include <memory>
#include <mutex>
#include <vector>

namespace viewer_cursor_state {
struct Pointer {
    int screen = 0, x = 0, y = 0;
    HCURSOR handle = LoadCursorW(nullptr, MAKEINTRESOURCEW(32512));
    bool owned = false;
    ~Pointer() {
        if (owned)
            DestroyCursor(handle);
    }

    void draw(HWND canvas, int atX, int atY) const {
        if (!handle)
            return;
        // STATIC uses CS_PARENTDC. Skip that style so the echo is clipped to the
        // canvas, the only region the next video frame will repaint.
        if (HDC dc = GetDCEx(canvas, nullptr, DCX_CACHE)) {
            DrawIconEx(dc, atX - x, atY - y, handle, 0, 0, 0, nullptr, DI_NORMAL);
            ReleaseDC(canvas, dc);
        }
    }

    void load(int kind, int w, int h, int hotX, int hotY, const BYTE *rgba) {
        if (!rgba) {
            handle = kind ? LoadCursorW(nullptr, MAKEINTRESOURCEW(kind)) : nullptr;
        } else if (w > 0 && w <= 128 && h > 0 && h <= 128 && hotX >= 0 && hotX < w && hotY >= 0 &&
                   hotY < h) {
            BITMAPINFO bi{};
            bi.bmiHeader.biSize = sizeof(BITMAPINFOHEADER);
            bi.bmiHeader.biWidth = w;
            bi.bmiHeader.biHeight = -h;
            bi.bmiHeader.biPlanes = 1;
            bi.bmiHeader.biBitCount = 32;
            void *pixels = nullptr;
            auto color = CreateDIBSection(nullptr, &bi, DIB_RGB_COLORS, &pixels, nullptr, 0);
            std::vector<BYTE> maskBits(((w + 15) / 16) * 2 * h, 0);
            auto mask = CreateBitmap(w, h, 1, 1, maskBits.data());
            if (color && mask) {
                auto bgra = static_cast<BYTE *>(pixels);
                bool visible = false;
                for (int i = 0; i < 4 * w * h; i += 4) {
                    int alpha = rgba[i + 3];
                    visible |= alpha != 0;
                    for (int k = 0; k < 3; ++k)
                        bgra[i + k] = rgba[i + 2 - k];
                    bgra[i + 3] = BYTE(alpha);
                }
                ICONINFO info{FALSE, DWORD(hotX), DWORD(hotY), mask, color};
                if (visible) {
                    if (auto cursor = CreateIconIndirect(&info)) {
                        handle = cursor;
                        owned = true;
                    }
                } else {
                    handle = nullptr;
                }
            }
            if (color)
                DeleteObject(color);
            if (mask)
                DeleteObject(mask);
        }
        ICONINFO info{};
        if (handle && GetIconInfo(handle, &info)) {
            x = int(info.xHotspot);
            y = int(info.yHotspot);
            DeleteObject(info.hbmMask);
            if (info.hbmColor)
                DeleteObject(info.hbmColor);
        }
    }
};

// The decoder paints an observer's pointer. The UI thread retains its own
// reference until it has actually switched the OS cursor.
inline std::mutex lock;
inline auto pending = std::make_shared<Pointer>();
inline auto shown = pending;
inline std::shared_ptr<Pointer> snapshot() {
    std::lock_guard guard(lock);
    return pending;
}
} // namespace viewer_cursor_state
