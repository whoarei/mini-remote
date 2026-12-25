// Windows desktop backend. The worker creates an encoder only after consent.
#define NOMINMAX
#define WIN32_LEAN_AND_MEAN
#include <winsock2.h>
#include <ws2tcpip.h>
#pragma comment(lib, "ws2_32.lib")
#include <windows.h>
#include <wtsapi32.h>
#pragma comment(lib, "Wtsapi32.lib")
#include <mfapi.h>
#include <mfidl.h>
#include <mferror.h>
#include <wmcodecdsp.h>
#include <codecapi.h>
#include <wrl/client.h>
#include <atomic>
#include <chrono>
#include <algorithm>
#include <thread>
#include <string>
#include <memory>
#include <vector>
#include <cstdio>
#include "session_bar.hpp"
#include "session_lock.hpp"
#include "cursor_capture.hpp"
#ifndef MR_DESKTOP_AGENT
#include "session_client.inc"
#include "desktop_bridge.inc"
#endif
using Microsoft::WRL::ComPtr;
namespace {
using session_bar::stopped;
struct Screens {
    int (*out)[5];
    int count, capacity;
};
BOOL CALLBACK addScreen(HMONITOR m, HDC, LPRECT, LPARAM arg) {
    auto &s = *reinterpret_cast<Screens *>(arg);
    MONITORINFO info{sizeof(info)};
    if (s.count >= s.capacity || !GetMonitorInfoW(m, &info))
        return FALSE;
    auto r = info.rcMonitor;
    int *v = s.out[s.count++];
    v[0] = r.left;
    v[1] = r.top;
    v[2] = r.right - r.left;
    v[3] = r.bottom - r.top;
    v[4] = (info.dwFlags & MONITORINFOF_PRIMARY) != 0;
    return TRUE;
}
} // namespace
#ifdef MR_DESKTOP_AGENT
namespace {
static bool activeSession();
static bool defaultDesktop();
}
#else
#include "interactive_desktop.inc"
#endif
extern "C" bool win_available() {
    if (stopped)
        return false;
    // The media loop polls frequently. Avoid a WTS round trip for every frame.
    static thread_local ULONGLONG last = 0;
    const auto now = GetTickCount64();
    bool ok = defaultDesktop();
    if (ok && (!last || now - last >= 100)) {
        ok = activeSession();
        last = now;
    }
    if (!ok)
        stopped = true;
    return ok;
}
extern "C" int win_monitors(int (*out)[5], int count) {
    SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    Screens s{out, 0, count};
    return EnumDisplayMonitors(nullptr, nullptr, addScreen, (LPARAM)&s) ? s.count : -1;
}
extern "C" bool win_unicode(const wchar_t *text, size_t len) {
    if (!win_available() || !len || len > 1536)
        return false;
    std::vector<INPUT> keys(len * 2);
    for (size_t i = 0; i < keys.size(); ++i) {
        keys[i].type = INPUT_KEYBOARD;
        keys[i].ki.wScan = text[i / 2];
        keys[i].ki.dwFlags = KEYEVENTF_UNICODE | (i % 2 ? KEYEVENTF_KEYUP : 0);
    }
    return SendInput(UINT(keys.size()), keys.data(), sizeof(INPUT)) == keys.size();
}
extern "C" size_t win_clip_read(wchar_t *text, size_t cap) {
    if (!win_available() || !OpenClipboard(nullptr))
        return 0;
    size_t n = 0;
    if (auto data = GetClipboardData(CF_UNICODETEXT)) {
        if (auto p = static_cast<const wchar_t *>(GlobalLock(data))) {
            size_t limit = std::min(cap, GlobalSize(data) / sizeof(wchar_t));
            size_t count = wcsnlen_s(p, limit);
            if (count < limit) {
                n = count;
                std::copy_n(p, n, text);
            }
            GlobalUnlock(data);
        }
    }
    CloseClipboard();
    return n;
}
extern "C" bool win_clip_write(const wchar_t *text, size_t len) {
    if (!win_available() || !len || len > 1536)
        return false;
    HGLOBAL data = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, (len + 1) * sizeof(wchar_t));
    if (!data)
        return false;
    bool ok = false;
    if (auto p = static_cast<wchar_t *>(GlobalLock(data))) {
        std::copy_n(text, len, p);
        GlobalUnlock(data);
        HWND owner = CreateWindowW(L"STATIC", L"", 0, 0, 0, 0, 0, HWND_MESSAGE, nullptr, nullptr, nullptr);
        if (owner) {
            if (OpenClipboard(owner)) {
                ok = EmptyClipboard() && SetClipboardData(CF_UNICODETEXT, data);
                CloseClipboard();
            }
            DestroyWindow(owner);
        }
    }
    if (!ok)
        GlobalFree(data);
    return ok;
}
extern "C" int win_cursor_shape(BYTE *out, unsigned long long previous) {
    return cursor_capture::sample(out, previous);
}
extern "C" bool win_cursor(int *x, int *y) {
    POINT p{};
    if (!GetCursorPos(&p))
        return false;
    *x = p.x;
    *y = p.y;
    return true;
}
extern "C" bool win_inject(int kind, unsigned short code, bool down, int x, int y) {
    if (!win_available() && !(!down && (kind == 1 || kind == 2)))
        return false;
    if (kind == 0) {
        // SetCursorPos alone leaves Windows in touch mode. Deliver the actual
        // requested motion as mouse input to restore cursor feedback. Aim at
        // pixel centers on the virtual desktop, including negative origins.
        CURSORINFO cursor{};
        cursor.cbSize = sizeof(cursor);
        if (GetCursorInfo(&cursor) && (cursor.flags & CURSOR_SUPPRESSED)) {
            const auto dx = static_cast<long long>(x) - GetSystemMetrics(SM_XVIRTUALSCREEN);
            const auto dy = static_cast<long long>(y) - GetSystemMetrics(SM_YVIRTUALSCREEN);
            const int width = GetSystemMetrics(SM_CXVIRTUALSCREEN);
            const int height = GetSystemMetrics(SM_CYVIRTUALSCREEN);
            if (dx >= 0 && dx < width && dy >= 0 && dy < height) {
                INPUT motion{};
                motion.type = INPUT_MOUSE;
                motion.mi.dwFlags = MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK;
                motion.mi.dx = LONG((2 * dx + 1) * 32768 / width);
                motion.mi.dy = LONG((2 * dy + 1) * 32768 / height);
                if (SendInput(1, &motion, sizeof(motion)) == 1)
                    return true;
            }
        }
        return SetCursorPos(x, y) != 0;
    }
    INPUT e{};
    if (kind == 1) {
        e.type = INPUT_KEYBOARD;
        e.ki.wScan = code & 255;
        e.ki.dwFlags = KEYEVENTF_SCANCODE | ((code & 256) ? KEYEVENTF_EXTENDEDKEY : 0) |
                       (down ? 0 : KEYEVENTF_KEYUP);
    } else if (kind == 2 && code >= 1 && code <= 3) {
        DWORD flags[] = {MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_RIGHTDOWN};
        e.mi.dwFlags = flags[code - 1] << (down ? 0 : 1);
    } else if (kind == 3 && code >= 4 && code <= 7) {
        e.mi.dwFlags = code < 6 ? MOUSEEVENTF_WHEEL : MOUSEEVENTF_HWHEEL;
        e.mi.mouseData = (code == 4 || code == 7) ? WHEEL_DELTA : -WHEEL_DELTA;
    } else
        return false;
    return SendInput(1, &e, sizeof(e)) == 1;
}

namespace {
#define CHECK(call)                                                                                      \
    do {                                                                                                 \
        HRESULT hr_ = (call);                                                                            \
        if (FAILED(hr_)) {                                                                               \
            fprintf(stderr, "encoder line %d: %08lx\n", __LINE__, hr_);                                  \
            return false;                                                                                \
        }                                                                                                \
    } while (0)
struct Encoder {
    ComPtr<IMFTransform> codec;
    HDC screen = nullptr, mem = nullptr;
    HBITMAP bmp = nullptr;
    HGDIOBJ old = nullptr;
    BYTE *pixels = nullptr;
    int x, y, sw, sh, w, h;
    unsigned fps, profileMbps = 0, bitratePercent = 100;
    LONGLONG frame = 0;
    long long captureUs = 0, encodeUs = 0;
    unsigned timedFrames = 0;
    bool com = false, mf = false;
    ~Encoder() {
        if (old)
            SelectObject(mem, old);
        if (bmp)
            DeleteObject(bmp);
        if (mem)
            DeleteDC(mem);
        if (screen)
            ReleaseDC(nullptr, screen);
        codec.Reset();
        if (mf)
            MFShutdown();
        if (com)
            CoUninitialize();
    }
    bool option(const GUID &key, ULONG value, bool flag = false) {
        ComPtr<ICodecAPI> api;
        if (FAILED(codec.As(&api)))
            return false;
        VARIANT v{};
        v.vt = static_cast<VARTYPE>(flag ? VT_BOOL : VT_UI4);
        if (flag)
            v.boolVal = value ? VARIANT_TRUE : VARIANT_FALSE;
        else
            v.ulVal = value;
        return SUCCEEDED(api->SetValue(&key, &v));
    }
    bool start(const int *r, unsigned rate, unsigned mbps) {
        x = r[0];
        y = r[1];
        sw = r[2];
        sh = r[3];
        w = r[4];
        h = r[5];
        fps = rate;
        profileMbps = mbps;
        CHECK(CoInitializeEx(nullptr, COINIT_MULTITHREADED));
        com = true;
        CHECK(MFStartup(MF_VERSION));
        mf = true;
        CHECK(CoCreateInstance(CLSID_CMSH264EncoderMFT, nullptr, CLSCTX_INPROC_SERVER,
                               IID_PPV_ARGS(&codec)));
        option(CODECAPI_AVLowLatencyMode, 1, true);
        option(CODECAPI_AVEncMPVDefaultBPictureCount, 0);
        option(CODECAPI_AVEncMPVGOPSize, rate);
        for (bool output : {true, false}) {
            ComPtr<IMFMediaType> type;
            CHECK(MFCreateMediaType(&type));
            CHECK(type->SetGUID(MF_MT_MAJOR_TYPE, MFMediaType_Video));
            CHECK(type->SetGUID(MF_MT_SUBTYPE, output ? MFVideoFormat_H264 : MFVideoFormat_NV12));
            CHECK(MFSetAttributeSize(type.Get(), MF_MT_FRAME_SIZE, w, h));
            CHECK(MFSetAttributeRatio(type.Get(), MF_MT_FRAME_RATE, rate, 1));
            CHECK(MFSetAttributeRatio(type.Get(), MF_MT_PIXEL_ASPECT_RATIO, 1, 1));
            CHECK(type->SetUINT32(MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive));
            if (output) {
                CHECK(type->SetUINT32(MF_MT_AVG_BITRATE, mbps * 1000000));
                CHECK(type->SetUINT32(MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_High));
                CHECK(codec->SetOutputType(0, type.Get(), 0));
            } else {
                CHECK(type->SetUINT32(MF_MT_DEFAULT_STRIDE, w));
                CHECK(codec->SetInputType(0, type.Get(), 0));
            }
        }
        CHECK(codec->ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0));
        CHECK(codec->ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0));
        SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        screen = GetDC(nullptr);
        mem = CreateCompatibleDC(screen);
        BITMAPINFO bi{};
        auto &a = bi.bmiHeader;
        a.biSize = sizeof(a);
        a.biWidth = w;
        a.biHeight = -h;
        a.biPlanes = 1;
        a.biBitCount = 32;
        a.biCompression = BI_RGB;
        bmp = CreateDIBSection(mem, &bi, DIB_RGB_COLORS, reinterpret_cast<void **>(&pixels), nullptr, 0);
        if (!screen || !mem || !bmp || !pixels)
            return false;
        old = SelectObject(mem, bmp);
        SetStretchBltMode(mem, COLORONCOLOR);
        return old != nullptr;
    }
    void nv12(BYTE *dst) {
        auto uv = dst + w * h;
        for (int j = 0; j < h; j++) {
            const auto src = pixels + j * w * 4;
            for (int i = 0; i < w; i++) {
                int b = src[i * 4], g = src[i * 4 + 1], r = src[i * 4 + 2];
                *dst++ = BYTE(((66 * r + 129 * g + 25 * b + 128) >> 8) + 16);
                if (((i | j) & 1) == 0) {
                    *uv++ = BYTE(((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128);
                    *uv++ = BYTE(((112 * r - 94 * g - 18 * b + 128) >> 8) + 128);
                }
            }
        }
    }
    bool encode(BYTE *dest, int capacity, int &len) {
        const DWORD size = w * h * 3 / 2;
        ComPtr<IMFSample> in;
        ComPtr<IMFMediaBuffer> buf;
        CHECK(MFCreateSample(&in));
        CHECK(MFCreateMemoryBuffer(size, &buf));
        BYTE *p;
        CHECK(buf->Lock(&p, nullptr, nullptr));
        nv12(p);
        CHECK(buf->Unlock());
        CHECK(buf->SetCurrentLength(size));
        CHECK(in->AddBuffer(buf.Get()));
        CHECK(in->SetSampleTime(frame * 10000000 / fps));
        CHECK(in->SetSampleDuration(10000000 / fps));
        if (frame % fps == 0)
            option(CODECAPI_AVEncVideoForceKeyFrame, 1);
        ++frame;
        CHECK(codec->ProcessInput(0, in.Get(), 0));
        MFT_OUTPUT_STREAM_INFO info{};
        CHECK(codec->GetOutputStreamInfo(0, &info));
        ComPtr<IMFSample> out;
        ComPtr<IMFMediaBuffer> data;
        CHECK(MFCreateSample(&out));
        CHECK(MFCreateMemoryBuffer(std::max<DWORD>(info.cbSize, capacity), &data));
        CHECK(out->AddBuffer(data.Get()));
        MFT_OUTPUT_DATA_BUFFER result{};
        result.pSample = out.Get();
        DWORD status = 0;
        HRESULT hr = codec->ProcessOutput(0, 1, &result, &status);
        if (result.pEvents)
            result.pEvents->Release();
        if (hr == MF_E_TRANSFORM_NEED_MORE_INPUT) {
            len = 0;
            return true;
        }
        CHECK(hr);
        DWORD bytes = 0;
        CHECK(data->GetCurrentLength(&bytes));
        if (bytes > DWORD(capacity))
            return false;
        CHECK(data->Lock(&p, nullptr, nullptr));
        memcpy(dest, p, bytes);
        CHECK(data->Unlock());
        len = bytes;
        return true;
    }
};
// The console agent serializes requests for all subscribers on one pipe.
// Keep one encoder per active view. Desktop worker threads only use slot 0.
#ifdef MR_DESKTOP_AGENT
thread_local std::unique_ptr<Encoder> encoders[17];
thread_local int videoSlot = 0;
static void selectVideo(int slot) { videoSlot = slot; }
#define video encoders[videoSlot]
#else
thread_local std::unique_ptr<Encoder> video;
#endif
} // namespace
extern "C" bool win_video_start(const int *rect, unsigned fps, unsigned mbps) {
    video = std::make_unique<Encoder>();
    if (video->start(rect, fps, mbps))
        return true;
    video.reset();
    return false;
}
extern "C" void win_video_adjust(unsigned percent, bool refresh) {
    auto &v = *video;
    if (percent >= 25 && percent <= 100 && percent != v.bitratePercent) {
        if (!v.option(CODECAPI_AVEncCommonMeanBitRate, v.profileMbps * 10000 * percent))
            fprintf(stderr, "encoder rejected dynamic bitrate\n");
        v.bitratePercent = percent;
    }
    if (refresh)
        v.option(CODECAPI_AVEncVideoForceKeyFrame, 1);
}
extern "C" int win_frame(BYTE *dest, int capacity) {
    auto &v = *video;
    using namespace std::chrono;
    const auto started = steady_clock::now();
    if (!win_available() ||
        !StretchBlt(v.mem, 0, 0, v.w, v.h, v.screen, v.x, v.y, v.sw, v.sh, SRCCOPY | CAPTUREBLT))
        return -1;
    GdiFlush();
    int len = 0;
    const auto captured = steady_clock::now();
    if (!v.encode(dest, capacity, len))
        return -1;
    v.captureUs += duration_cast<microseconds>(captured - started).count();
    v.encodeUs += duration_cast<microseconds>(steady_clock::now() - captured).count();
    ++v.timedFrames;
    return len;
}
// Called by the desktop encoder worker, on its owning thread.
extern "C" unsigned win_frame_times(double *captureMs, double *encodeMs) {
    auto &v = *video;
    const unsigned count = v.timedFrames;
    if (count) {
        *captureMs = static_cast<double>(v.captureUs) / (1000.0 * count);
        *encodeMs = static_cast<double>(v.encodeUs) / (1000.0 * count);
        v.timedFrames = 0;
        v.captureUs = v.encodeUs = 0;
    }
    return count;
}
extern "C" void win_video_stop() { video.reset(); }
#ifdef MR_DESKTOP_AGENT
#undef video
#endif
