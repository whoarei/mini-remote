#pragma once
#include "desktop_duplication.hpp"
#include <optional>

namespace desktop_capture {
enum class Result { Frame, Idle, UseGdi };

// One per active view. A missing presentation is normal on an idle desktop.
// Keep input live (sender stalls at 800 ms), and honour explicit IDR requests
// even if there have been no changes since the last encode.
template <class Provider = Duplication> class Stream {
    std::optional<Provider> source;
    ULONGLONG started = 0, lastFrame = 0, retryAt = 0;
    bool ready = false;
    unsigned rate = 0;

    Result fallback(HRESULT hr, ULONGLONG now) {
        source.reset();
        ready = false;
        error = hr;
        // Mode changes and lost devices may recover. Avoid reinitialising the
        // driver on every frame when duplication isn't supported.
        switch (hr) {
        case DXGI_ERROR_ACCESS_LOST:
        case DXGI_ERROR_DEVICE_REMOVED:
        case DXGI_ERROR_DEVICE_RESET:
        case DXGI_ERROR_NOT_CURRENTLY_AVAILABLE:
        case DXGI_ERROR_WAIT_TIMEOUT:
            retryAt = now + 3000;
            break;
        default:
            enabled = false;
        }
        return Result::UseGdi;
    }

  public:
    Region region{};
    bool enabled = false;
    HRESULT error = S_OK;

    void start(const int *r, unsigned fps, bool single) {
        region = {r[0], r[1], r[2], r[3], r[4], r[5]};
        rate = fps;
        enabled = single;
    }

    Result poll(Image &out, ULONGLONG now, bool refresh) {
        if (!enabled || now < retryAt)
            return Result::UseGdi;
        if (!source) {
            const HRESULT hr = source.emplace().open(region, rate);
            if (FAILED(hr))
                return fallback(hr, now);
            started = now;
        }
        const auto age = now - lastFrame;
        const auto hr = source->acquire(out, ready && (refresh || age >= 150),
                                        !ready     ? 12u
                                        : age < 50 ? 2u
                                                   : 0u);
        if (FAILED(hr))
            return fallback(hr, now);
        if (hr == S_FALSE) {
            if (!ready && now - started >= 150)
                return fallback(DXGI_ERROR_WAIT_TIMEOUT, now);
            return Result::Idle;
        }
        ready = true;
        lastFrame = now;
        error = S_OK;
        return Result::Frame;
    }

    void unmap() {
        if (source)
            source->unmap();
    }
    void disable() {
        source.reset();
        enabled = false;
    }
};

class Gdi {
    HDC screen = nullptr, mem = nullptr;
    HBITMAP bmp = nullptr;
    HGDIOBJ old = nullptr;
    BYTE *pixels = nullptr;

    bool init(const Region &r) {
        screen = GetDC(nullptr);
        if (!screen)
            return false;
        mem = CreateCompatibleDC(screen);
        if (!mem)
            return false;
        BITMAPINFO bi{};
        auto &a = bi.bmiHeader;
        a.biSize = sizeof(a);
        a.biWidth = r.w;
        a.biHeight = -r.h;
        a.biPlanes = 1;
        a.biBitCount = 32;
        a.biCompression = BI_RGB;
        bmp = CreateDIBSection(mem, &bi, DIB_RGB_COLORS, reinterpret_cast<void **>(&pixels), nullptr, 0);
        if (!bmp || !pixels)
            return false;
        old = SelectObject(mem, bmp);
        SetStretchBltMode(mem, COLORONCOLOR);
        return old != nullptr;
    }

  public:
    Gdi() = default;
    Gdi(const Gdi &) = delete;
    Gdi &operator=(const Gdi &) = delete;
    ~Gdi() {
        if (old)
            SelectObject(mem, old);
        if (bmp)
            DeleteObject(bmp);
        if (mem)
            DeleteDC(mem);
        if (screen)
            ReleaseDC(nullptr, screen);
    }
    bool grab(const Region &r, Image &out) {
        if (!mem && !init(r))
            return false;
        if (!StretchBlt(mem, 0, 0, r.w, r.h, screen, r.x, r.y, r.sw, r.sh, SRCCOPY | CAPTUREBLT))
            return false;
        GdiFlush();
        out = {pixels, UINT(r.w) * 4};
        return true;
    }
};

struct Timing {
    unsigned frames = 0, updates = 0, repeats = 0, idle = 0;
    long long captureUs = 0, encodeUs = 0;
    Backend backend = Backend::Gdi;

    void record(const Image &image, long long capture, long long encode) {
        ++frames;
        captureUs += capture;
        encodeUs += encode;
        backend = image.backend;
        if (image.backend != Backend::Gdi) {
            if (image.repeat)
                ++repeats;
            else
                ++updates;
        }
    }

    // First three words match the 0.34.0 pipe reply. An update is a desktop
    // presentation, not proof that every pixel differs from the last frame.
    void take(unsigned *out, HRESULT error) {
        const unsigned fields[]{frames,
                                frames ? unsigned((captureUs + frames / 2) / frames) : 0,
                                frames ? unsigned((encodeUs + frames / 2) / frames) : 0,
                                unsigned(backend),
                                updates,
                                repeats,
                                idle,
                                unsigned(error)};
        std::copy_n(fields, 8, out);
        *this = {};
    }
};
} // namespace desktop_capture
