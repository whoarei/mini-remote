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
#include <mutex>
#include <wrl/implements.h>
#include <vector>
#include <cstdio>
#include "session_bar.hpp"
#include "desktop_capture.hpp"
#include "video_limits.hpp"
#include "session_lock.hpp"
#include "cursor_capture.hpp"
#include "drop_files.hpp"
#include "virtual_display.hpp"
#ifndef MR_DESKTOP_AGENT
#include "shell_drop.hpp"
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
extern "C" int win_virtual_output(const int *r, int *out) {
    static std::mutex mutex;
    std::lock_guard guard(mutex);
#ifndef MR_DESKTOP_AGENT
    if (!win_desktop_unlocked() || win_session_protocol() != 0)
        return 0;
#endif
    if (!virtual_display::validRequest(r))
        return 0;
    virtual_display::Driver driver;
    if (!driver.open()) {
        if (r[1] != virtual_display::Probe)
            return 0;
        // Distinguish a missing or inaccessible driver from a locked desktop
        // or old service. Only the former can show installation guidance.
        std::fill_n(out, 10, 0);
        out[2] = -1;
        return 10 * sizeof(int);
    }
    int monitors[16][5]{};
    return virtual_display::execute(driver, r, out, win_monitors(monitors, 16));
}
extern "C" bool win_unicode(const wchar_t *text, size_t len) {
    if (!win_available() || !len || len > 1536 || session_bar::priority(GetTickCount64()))
        return false;
    std::vector<INPUT> keys(len * 2);
    for (size_t i = 0; i < keys.size(); ++i) {
        keys[i].type = INPUT_KEYBOARD;
        keys[i].ki.dwExtraInfo = session_bar::InjectedTag;
        keys[i].ki.wScan = text[i / 2];
        keys[i].ki.dwFlags = KEYEVENTF_UNICODE | (i % 2 ? KEYEVENTF_KEYUP : 0);
    }
    return SendInput(UINT(keys.size()), keys.data(), sizeof(INPUT)) == keys.size();
}
extern "C" uint32_t win_clip_sequence() { return GetClipboardSequenceNumber(); }
// In the console agent only classify the pressed surface. Folder lookup
// and file I/O remain in the signed-in user's process.
extern "C" bool win_shell_point(int x, int y) {
    HWND hit = WindowFromPoint({x, y});
    HWND root = GetAncestor(hit, GA_ROOT);
    wchar_t cls[64]{};
    if (!root || !GetClassNameW(root, cls, 64) ||
        (wcscmp(cls, L"Progman") && wcscmp(cls, L"WorkerW") &&
         wcscmp(cls, L"CabinetWClass") && wcscmp(cls, L"ExploreWClass")))
        return false;
    for (int i = 0; hit && hit != root && i < 20; ++i, hit = GetParent(hit))
        if (GetClassNameW(hit, cls, 64) && !wcscmp(cls, L"SHELLDLL_DefView"))
            return true;
    return false;
}
extern "C" uintptr_t win_file_target() { return uintptr_t(GetForegroundWindow()); }
// OLE may own the clipboard through a hidden window of the focused app.
// A sequence change alone could belong to an unrelated background process.
extern "C" bool win_clip_source(uintptr_t target) {
    HWND focus = reinterpret_cast<HWND>(target);
    HWND owner = GetClipboardOwner();
    DWORD expected = 0, actual = 0;
    return focus && owner && focus == GetForegroundWindow() &&
           GetWindowThreadProcessId(focus, &expected) && GetWindowThreadProcessId(owner, &actual) &&
           expected && expected == actual;
}
#ifndef MR_DESKTOP_AGENT
extern "C" size_t win_shell_files(int x, int y, bool source, wchar_t *names, size_t cap) {
    try {
        if (!win_available())
            return 0;
        auto paths = shell_drop::resolve({x, y}, source);
        size_t used = 0;
        for (auto &path : paths) {
            if (path.empty() || used + path.size() + 1 > cap)
                return 0;
            std::copy_n(path.c_str(), path.size() + 1, names + used);
            used += path.size() + 1;
        }
        return used;
    } catch (...) {
        return 0;
    }
}
#endif
extern "C" size_t win_file_read(wchar_t *out, size_t cap) {
    if (!win_available() || !OpenClipboard(nullptr))
        return 0;
    size_t len = 0;
    if (auto drop = static_cast<HDROP>(GetClipboardData(CF_HDROP))) {
        auto names = fileNames(drop);
        if (!names.empty() && names.size() <= cap) {
            std::copy(names.begin(), names.end(), out);
            len = names.size();
        } else {
            len = SIZE_MAX;
        }
    }
    CloseClipboard();
    return len;
}
extern "C" bool win_clip_shortcut(bool paste) {
    if (!win_available() || session_bar::priority(GetTickCount64()))
        return false;
    // Submit the full chord together. Don't leave Ctrl held after a partial send.
    INPUT keys[4]{};
    for (int i = 0; i < 4; ++i) {
        keys[i].type = INPUT_KEYBOARD;
        keys[i].ki.dwExtraInfo = session_bar::InjectedTag;
        keys[i].ki.wScan = i == 0 || i == 3 ? 29 : paste ? 47 : 46;
        keys[i].ki.dwFlags = KEYEVENTF_SCANCODE | (i >= 2 ? KEYEVENTF_KEYUP : 0);
    }
    const UINT sent = SendInput(4, keys, sizeof(INPUT));
    if (sent && sent < 4)
        SendInput(2, keys + 2, sizeof(INPUT));
    return sent == 4;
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
static bool writeClipboard(UINT format, const wchar_t *text, size_t len, const uint32_t *before) {
    const size_t header = format == CF_HDROP ? sizeof(DROPFILES) : 0;
    HGLOBAL data = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, header + (len + 1) * sizeof(wchar_t));
    if (!data)
        return false;
    bool ok = false;
    if (auto p = static_cast<wchar_t *>(GlobalLock(data))) {
        if (header) {
            auto files = reinterpret_cast<DROPFILES *>(p);
            files->pFiles = sizeof(DROPFILES);
            files->fWide = TRUE;
            p += header / sizeof(wchar_t);
        }
        std::copy_n(text, len, p);
        GlobalUnlock(data);
        HWND owner = CreateWindowW(L"STATIC", L"", 0, 0, 0, 0, 0, HWND_MESSAGE, nullptr, nullptr, nullptr);
        if (owner) {
            if (OpenClipboard(owner)) {
                // Recheck under the clipboard lock, before clearing newer local data.
                ok = (!before || *before == win_clip_sequence()) &&
                     EmptyClipboard() && SetClipboardData(format, data);
                CloseClipboard();
            }
            DestroyWindow(owner);
        }
    }
    if (!ok)
        GlobalFree(data);
    return ok;
}
extern "C" bool win_clip_write(const wchar_t *text, size_t len, const uint32_t *before = nullptr) {
    return win_available() && len && len <= 1536 && writeClipboard(CF_UNICODETEXT, text, len, before);
}
extern "C" bool win_file_write(const wchar_t *files, size_t len, uint32_t before, uintptr_t target) {
    if (!win_available() || !len || len > 65535 || files[len - 1] ||
        (target && (target != win_file_target() || session_bar::priority(GetTickCount64()))))
        return false;
    if (!writeClipboard(CF_HDROP, files, len, &before))
        return false;
    return !target || (target == win_file_target() && win_clip_shortcut(true));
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
    if ((!win_available() || session_bar::priority(GetTickCount64())) &&
        !(!down && (kind == 1 || kind == 2)))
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
                motion.mi.dwExtraInfo = session_bar::InjectedTag;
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
        e.ki.dwExtraInfo = session_bar::InjectedTag;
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
    if (kind != 1)
        e.mi.dwExtraInfo = session_bar::InjectedTag;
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
// The encoder may retain an input sample after ProcessInput. Reuse at most
// one NV12 buffer, and only after Media Foundation releases that sample.
// Getting the next frame never waits for a buffer to come back.
class InputBufferCache final
    : public Microsoft::WRL::RuntimeClass<Microsoft::WRL::RuntimeClassFlags<Microsoft::WRL::ClassicCom>,
                                          IMFAsyncCallback> {
    std::mutex lock;
    ComPtr<IMFMediaBuffer> idle;

  public:
    STDMETHODIMP GetParameters(DWORD *, DWORD *) override { return E_NOTIMPL; }
    STDMETHODIMP Invoke(IMFAsyncResult *result) override {
        ComPtr<IUnknown> object;
        ComPtr<IMFSample> sample;
        ComPtr<IMFMediaBuffer> buffer;
        if (SUCCEEDED(result->GetObject(&object)) && SUCCEEDED(object.As(&sample)) &&
            SUCCEEDED(sample->GetBufferByIndex(0, &buffer))) {
            std::lock_guard guard(lock);
            idle.Swap(buffer);
        }
        return S_OK;
    }
    bool acquire(DWORD size, ComPtr<IMFSample> &sample, ComPtr<IMFMediaBuffer> &buffer) {
        ComPtr<IMFTrackedSample> tracked;
        if (FAILED(MFCreateTrackedSample(&tracked)) || FAILED(tracked.As(&sample)) ||
            FAILED(tracked->SetAllocator(this, nullptr)))
            return false;
        {
            std::lock_guard guard(lock);
            idle.Swap(buffer);
        }
        return buffer || SUCCEEDED(MFCreateMemoryBuffer(size, &buffer));
    }
};

// A background desktop agent can be scheduled as non-interactive work on
// hybrid CPUs. Request HighQoS only on a thread capturing high resolution
// or 60 fps. Multiple console views share that thread and release it last.
struct CaptureQoS {
    static inline thread_local unsigned users = 0;
    bool active = false;
    CaptureQoS() = default;
    CaptureQoS(const CaptureQoS &) = delete;
    CaptureQoS &operator=(const CaptureQoS &) = delete;

    void start() {
        if (active)
            return;
        if (!users) {
            THREAD_POWER_THROTTLING_STATE state{THREAD_POWER_THROTTLING_CURRENT_VERSION, 0, 0};
            auto thread = GetCurrentThread();
            if (!GetThreadInformation(thread, ThreadPowerThrottling, &state, sizeof(state)) ||
                state.ControlMask)
                return; // Respect an existing explicit thread policy.
            state.ControlMask = THREAD_POWER_THROTTLING_EXECUTION_SPEED;
            state.StateMask = 0;
            if (!SetThreadInformation(thread, ThreadPowerThrottling, &state, sizeof(state)))
                return;
        }
        active = true;
        ++users;
    }
    ~CaptureQoS() {
        if (active && --users == 0) {
            THREAD_POWER_THROTTLING_STATE state{THREAD_POWER_THROTTLING_CURRENT_VERSION, 0, 0};
            SetThreadInformation(GetCurrentThread(), ThreadPowerThrottling, &state, sizeof(state));
        }
    }
};

struct Encoder {
    CaptureQoS scheduling;
    ComPtr<InputBufferCache> inputCache;
    ComPtr<IMFTransform> codec;
    desktop_capture::Stream<> capture;
    desktop_capture::Gdi gdi;
    desktop_capture::Timing timing;
    int w, h;
    unsigned fps, profileMbps = 0, bitratePercent = 100;
    LONGLONG frame = 0, nextKey = 0;
    unsigned gop = 0;
    video_limits::Recovery recovery;
    bool com = false, mf = false;
    ~Encoder() {
        capture.disable();
        codec.Reset();
        inputCache.Reset();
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
    bool start(const int *r, unsigned rate, unsigned mbps, bool single) {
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
        // Large text-heavy IDRs can exceed the UDP send buffer. Preserve
        // the bitrate target, but avoid spending it all on a single refresh.
        const bool large = w > 1920 && h > 1080;
        if (large || rate > 30)
            scheduling.start();
        gop = large ? rate * 3 : rate;
        if (large) {
            inputCache = Microsoft::WRL::Make<InputBufferCache>();
            option(CODECAPI_AVEncCommonQualityVsSpeed, 30);
            option(CODECAPI_AVEncH264CABACEnable, 1, true);
            option(CODECAPI_AVEncVideoMinQP, w == 3840 && h == 2160 ? 26 : 22);
        }
        option(CODECAPI_AVEncMPVGOPSize, gop);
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
        capture.start(r, rate, single);
        return true;
    }
    bool encode(const desktop_capture::Image &image, BYTE *dest, int capacity, int &len) {
        const DWORD size = w * h * 3 / 2;
        ComPtr<IMFSample> in;
        ComPtr<IMFMediaBuffer> buf;
        if (!inputCache || !inputCache->acquire(size, in, buf)) {
            inputCache.Reset();
            in.Reset();
            CHECK(MFCreateSample(&in));
            CHECK(MFCreateMemoryBuffer(size, &buf));
        }
        BYTE *p;
        CHECK(buf->Lock(&p, nullptr, nullptr));
        image.toNv12(p, w, h);
        capture.unmap();
        CHECK(buf->Unlock());
        CHECK(buf->SetCurrentLength(size));
        CHECK(in->AddBuffer(buf.Get()));
        CHECK(in->SetSampleTime(frame * 10000000 / fps));
        CHECK(in->SetSampleDuration(10000000 / fps));
        if (frame >= nextKey) {
            option(CODECAPI_AVEncVideoForceKeyFrame, 1);
            nextKey = frame + gop;
        }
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
        CHECK(data->Lock(&p, nullptr, nullptr));
        const auto outcome = recovery.check(p, bytes, false, size_t(capacity));
        if (outcome == video_limits::Recovery::Send)
            memcpy(dest, p, bytes);
        CHECK(data->Unlock());
        if (outcome == video_limits::Recovery::Failed)
            return false;
        if (outcome == video_limits::Recovery::Refresh) {
            option(CODECAPI_AVEncVideoForceKeyFrame, 1);
            len = 0;
            return true;
        }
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
extern "C" bool win_video_start(const int *rect, unsigned fps, unsigned mbps, bool single) {
    video = std::make_unique<Encoder>();
    if (video->start(rect, fps, mbps, single))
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
        v.nextKey = v.frame;
}
extern "C" int win_frame(BYTE *dest, int capacity) {
    auto &v = *video;
    using namespace std::chrono;
    const auto started = steady_clock::now();
    if (!win_available())
        return -1;
    // A lock can still be on Default. Never reuse an unlocked GPU surface on
    // the lock screen, even before the old agent has exited.
    if (v.capture.enabled &&
        machine::sessionLock(WTS_CURRENT_SESSION) != machine::SessionLock::Unlocked) {
        v.capture.disable();
#ifndef MR_DESKTOP_AGENT
        return -1;
#endif
    }
    desktop_capture::Image image;
    const auto result =
        v.capture.poll(image, GetTickCount64(), v.frame >= v.nextKey || v.recovery.attempts);
    if (result == desktop_capture::Result::Idle) {
        ++v.timing.idle;
        return 0;
    }
    if (result == desktop_capture::Result::UseGdi &&
        (!win_available() || !v.gdi.grab(v.capture.region, image)))
        return -1;
    if (!win_available())
        return -1;
    int len = 0;
    const auto captured = steady_clock::now();
    if (!v.encode(image, dest, capacity, len))
        return -1;
    v.timing.record(image, duration_cast<microseconds>(captured - started).count(),
                    duration_cast<microseconds>(steady_clock::now() - captured).count());
    return len;
}
// Called by the desktop encoder worker, on its owning thread.
extern "C" void win_frame_times(unsigned *fields) {
    auto &v = *video;
    v.timing.take(fields, v.capture.error);
}
extern "C" void win_video_stop() { video.reset(); }
#ifdef MR_DESKTOP_AGENT
#undef video
#endif
