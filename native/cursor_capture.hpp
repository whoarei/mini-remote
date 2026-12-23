#pragma once
#include <windows.h>
#include <algorithm>
#include <cwchar>
#pragma comment(lib, "gdi32.lib")
#pragma comment(lib, "advapi32.lib")

namespace cursor_capture {
constexpr int side = 128;
constexpr int header = 20;

struct SystemCursor {
    int id;
    const wchar_t *role;
    const wchar_t *filename;
};
inline constexpr SystemCursor systemCursors[] = {
    {32512, L"Arrow", L"aero_arrow.cur"},         {32513, L"IBeam", L""},
    {32514, L"Wait", L"aero_busy.ani"},           {32515, L"Crosshair", L""},
    {32516, L"UpArrow", L"aero_up.cur"},          {32642, L"SizeNWSE", L"aero_nwse.cur"},
    {32643, L"SizeNESW", L"aero_nesw.cur"},       {32644, L"SizeWE", L"aero_ew.cur"},
    {32645, L"SizeNS", L"aero_ns.cur"},           {32646, L"SizeAll", L"aero_move.cur"},
    {32648, L"No", L"aero_unavail.cur"},          {32649, L"Hand", L"aero_link.cur"},
    {32650, L"AppStarting", L"aero_working.ani"}, {32651, L"Help", L"aero_help.cur"}};

inline const SystemCursor *standard(HCURSOR icon) {
    for (auto &entry : systemCursors)
        if (LoadCursorW(nullptr, MAKEINTRESOURCEW(entry.id)) == icon)
            return &entry;
    return nullptr;
}

// A theme can replace the image behind a shared IDC_* handle. Only classify
// the configured filename locally. Never open or transmit the path.
inline bool themed(const SystemCursor &entry) {
    wchar_t path[MAX_PATH]{};
    DWORD size = sizeof(path);
    if (RegGetValueW(HKEY_CURRENT_USER, L"Control Panel\\Cursors", entry.role,
                     RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ | RRF_NOEXPAND, nullptr, path,
                     &size) != ERROR_SUCCESS ||
        !path[0])
        return false;
    auto slash = wcsrchr(path, L'\\');
    return _wcsicmp(slash ? slash + 1 : path, entry.filename) != 0;
}

// Render on black and white to recover straight alpha for both ARGB and
// classic AND/XOR cursors. An XOR inversion has no exact RGBA equivalent.
inline int raster(HCURSOR icon, BYTE *out) {
    ICONINFO info{};
    if (!GetIconInfo(icon, &info))
        return 0;
    BITMAP bm{};
    GetObjectW(info.hbmMask, sizeof(bm), &bm);
    int w = bm.bmWidth, h = bm.bmHeight / (info.hbmColor ? 1 : 2);
    if (info.hbmColor)
        DeleteObject(info.hbmColor);
    DeleteObject(info.hbmMask);
    if (w <= 0 || h <= 0 || w > side || h > side || info.xHotspot >= DWORD(w) ||
        info.yHotspot >= DWORD(h))
        return 0;
    HDC dc = CreateCompatibleDC(nullptr);
    if (!dc)
        return 0;
    BITMAPINFO bi{};
    bi.bmiHeader.biSize = sizeof(BITMAPINFOHEADER);
    bi.bmiHeader.biWidth = w;
    bi.bmiHeader.biHeight = -2 * h;
    bi.bmiHeader.biPlanes = 1;
    bi.bmiHeader.biBitCount = 32;
    void *bits = nullptr;
    HBITMAP dib = CreateDIBSection(dc, &bi, DIB_RGB_COLORS, &bits, nullptr, 0);
    int size = 0;
    if (dib) {
        auto prev = SelectObject(dc, dib);
        int bytes = w * h * 4;
        auto black = static_cast<BYTE *>(bits);
        auto white = black + bytes;
        memset(black, 0, bytes);
        memset(white, 255, bytes);
        if (prev && DrawIconEx(dc, 0, 0, icon, w, h, 0, nullptr, DI_NORMAL) &&
            DrawIconEx(dc, 0, h, icon, w, h, 0, nullptr, DI_NORMAL)) {
            GdiFlush();
            out[0] = BYTE(w);
            out[1] = BYTE(h);
            out[2] = BYTE(info.xHotspot);
            out[3] = BYTE(info.yHotspot);
            for (int i = 0; i < bytes; i += 4) {
                int a = std::clamp(255 + black[i] - white[i], 0, 255);
                for (int j = 0; j < 3; ++j)
                    out[4 + i + j] = a ? BYTE(std::min(255, (black[i + 2 - j] * 255 + a / 2) / a)) : 0;
                out[4 + i + 3] = BYTE(a);
            }
            size = 4 + bytes;
        }
        SelectObject(dc, prev);
        DeleteObject(dib);
    }
    DeleteDC(dc);
    return size;
}

// Local desktop-agent IPC only. No HCURSOR ever crosses the network.
// x, y, system id (-1 unchanged), 64-bit local identity, optional bitmap.
inline int sample(BYTE *out, unsigned long long previous) {
    CURSORINFO c{};
    c.cbSize = sizeof(c);
    if (!GetCursorInfo(&c))
        return 0;
    // Touch suppression returns a null global handle even when the hovered
    // application has set a cursor. Keep it distinct from intentional hiding.
    auto icon = (c.flags & CURSOR_SUPPRESSED) ? LoadCursorW(nullptr, MAKEINTRESOURCEW(32512))
                                            : (c.flags & CURSOR_SHOWING) ? c.hCursor : nullptr;
    unsigned long long token = reinterpret_cast<UINT_PTR>(icon);
    int kind = 0, extra = 0;
    if (previous == token)
        kind = -1;
    else if (icon) {
        const auto entry = standard(icon);
        kind = entry ? entry->id : 32512;
        if (!entry || themed(*entry))
            extra = raster(icon, out + header);
    }
    memcpy(out, &c.ptScreenPos, 8);
    memcpy(out + 8, &kind, 4);
    memcpy(out + 12, &token, 8);
    return header + extra;
}
} // namespace cursor_capture
