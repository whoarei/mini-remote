#define NOMINMAX
#include <windows.h>
#include <windowsx.h>
#include <wrl/client.h>
#include <mfapi.h>
#include <mfidl.h>
#include <mferror.h>
#include <mftransform.h>
#include <wmcodecdsp.h>
#include <codecapi.h>
#include <d3d11.h>
#include <algorithm>
#include <cstdio>
#include <deque>
#include <vector>
#include <memory>
#include <d3d10.h>
#include <string>
#include <atomic>
#include <future>
#include <mutex>
#include <thread>
using Microsoft::WRL::ComPtr;
namespace {
void check(HRESULT hr) {
    if (FAILED(hr))
        throw hr;
}
struct Event {
    int type, a, b, c, d;
};
std::deque<Event> events;
std::mutex eventLock;
std::thread uiThread;
std::atomic<bool> running{true};
constexpr UINT ChangeView = WM_APP + 1, UpdateStatus = WM_APP + 2, Finish = WM_APP + 3;
void emit(Event e) {
    std::lock_guard<std::mutex> guard(eventLock);
    if (e.type == 1 && e.c == 0 && !events.empty() && events.back().type == 1 && events.back().c == 0)
        events.pop_back();
    if (events.size() < 512)
        events.push_back(e);
    else {
        events.clear();
        events.push_back({4});
    }
}
HWND window = nullptr, canvas = nullptr, status = nullptr;
std::vector<HWND> tabs;
RECT area = {};
int w = 1920, h = 1080, cursorX = -1, cursorY = -1;
// Only the UI thread touches the layout and HWND state. The decoder owns w/h.
int layoutWidth = 1920, layoutHeight = 1080;
bool full = false, hidden = false, allow = false;
ULONGLONG dragStart = 0;
RECT normal{};
struct Decoder {
    ComPtr<IMFTransform> mft;
    ComPtr<IMFDXGIDeviceManager> manager;
    ComPtr<ID3D11Device> device;
    ComPtr<ID3D11DeviceContext> context;
    ComPtr<ID3D11VideoDevice> vd;
    ComPtr<ID3D11VideoContext> vc;
    ComPtr<IDXGISwapChain> swap;
    ComPtr<ID3D11VideoProcessorEnumerator> enumerator;
    ComPtr<ID3D11VideoProcessor> processor;
    ComPtr<ID3D11VideoProcessorOutputView> target;
    ComPtr<ID3D11Texture2D> upload;
    bool dxva = false;
    UINT ow = 0, oh = 0;
    int64_t number = 0;
    void outputType() {
        for (int i = 0;; i++) {
            ComPtr<IMFMediaType> type;
            check(mft->GetOutputAvailableType(0, i, &type));
            GUID fmt;
            check(type->GetGUID(MF_MT_SUBTYPE, &fmt));
            if (fmt != MFVideoFormat_NV12)
                continue;
            check(mft->SetOutputType(0, type.Get(), 0));
            check(MFGetAttributeSize(type.Get(), MF_MT_FRAME_SIZE, &ow, &oh));
            if (ow < UINT(w) || oh < UINT(h) || ow > 4096 || oh > 2160)
                throw E_INVALIDARG;
            upload.Reset();
            return;
        }
    }
    void setup(bool hardware) {
        DXGI_SWAP_CHAIN_DESC sc{};
        sc.BufferDesc.Width = w;
        sc.BufferDesc.Height = h;
        sc.BufferDesc.Format = DXGI_FORMAT_B8G8R8A8_UNORM;
        sc.SampleDesc.Count = 1;
        sc.BufferUsage = DXGI_USAGE_RENDER_TARGET_OUTPUT;
        sc.BufferCount = 2;
        sc.Windowed = TRUE;
        sc.OutputWindow = canvas;
        sc.SwapEffect = DXGI_SWAP_EFFECT_DISCARD;
        check(D3D11CreateDeviceAndSwapChain(
            nullptr, D3D_DRIVER_TYPE_HARDWARE, nullptr,
            D3D11_CREATE_DEVICE_VIDEO_SUPPORT | D3D11_CREATE_DEVICE_BGRA_SUPPORT, nullptr, 0,
            D3D11_SDK_VERSION, &sc, &swap, &device, nullptr, &context));
        ComPtr<ID3D10Multithread> multi;
        check(context.As(&multi));
        multi->SetMultithreadProtected(TRUE);
        check(device.As(&vd));
        check(context.As(&vc));
        D3D11_VIDEO_PROCESSOR_CONTENT_DESC desc{};
        desc.InputFrameFormat = D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE;
        desc.InputWidth = desc.OutputWidth = w;
        desc.InputHeight = desc.OutputHeight = h;
        desc.InputFrameRate = desc.OutputFrameRate = {15, 1};
        desc.Usage = D3D11_VIDEO_USAGE_PLAYBACK_NORMAL;
        check(vd->CreateVideoProcessorEnumerator(&desc, &enumerator));
        check(vd->CreateVideoProcessor(enumerator.Get(), 0, &processor));
        D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC out{};
        out.ViewDimension = D3D11_VPOV_DIMENSION_TEXTURE2D;
        ComPtr<ID3D11Texture2D> back;
        check(swap->GetBuffer(0, IID_PPV_ARGS(&back)));
        check(vd->CreateVideoProcessorOutputView(back.Get(), enumerator.Get(), &out, &target));
        check(
            CoCreateInstance(CLSID_CMSH264DecoderMFT, nullptr, CLSCTX_INPROC_SERVER, IID_PPV_ARGS(&mft)));
        ComPtr<IMFAttributes> attr;
        check(mft->GetAttributes(&attr));
        attr->SetUINT32(MF_LOW_LATENCY, TRUE);
        ComPtr<ICodecAPI> codec;
        if (SUCCEEDED(mft.As(&codec))) {
            VARIANT v{};
            v.vt = VT_BOOL;
            v.boolVal = VARIANT_TRUE;
            codec->SetValue(&CODECAPI_AVLowLatencyMode, &v);
        }
        if (hardware) {
            UINT token = 0;
            check(MFCreateDXGIDeviceManager(&token, &manager));
            check(manager->ResetDevice(device.Get(), token));
            check(mft->ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER,
                                      reinterpret_cast<ULONG_PTR>(manager.Get())));
        }
        ComPtr<IMFMediaType> in;
        check(MFCreateMediaType(&in));
        check(in->SetGUID(MF_MT_MAJOR_TYPE, MFMediaType_Video));
        check(in->SetGUID(MF_MT_SUBTYPE, MFVideoFormat_H264));
        check(MFSetAttributeSize(in.Get(), MF_MT_FRAME_SIZE, w, h));
        check(MFSetAttributeRatio(in.Get(), MF_MT_FRAME_RATE, 15, 1));
        check(in->SetUINT32(MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive));
        check(mft->SetInputType(0, in.Get(), 0));
        outputType();
        check(mft->ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0));
        check(mft->ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0));
    }
    void present(IMFSample *sample) {
        ComPtr<IMFMediaBuffer> buf;
        check(sample->GetBufferByIndex(0, &buf));
        ComPtr<IMFDXGIBuffer> dx;
        ComPtr<ID3D11Texture2D> tex;
        UINT slice = 0;
        if (SUCCEEDED(buf.As(&dx))) {
            check(dx->GetResource(IID_PPV_ARGS(&tex)));
            check(dx->GetSubresourceIndex(&slice));
            dxva = true;
        } else {
            if (!upload) {
                D3D11_TEXTURE2D_DESC desc{};
                desc.Width = ow;
                desc.Height = oh;
                desc.Format = DXGI_FORMAT_NV12;
                desc.MipLevels = desc.ArraySize = desc.SampleDesc.Count = 1;
                desc.Usage = D3D11_USAGE_DEFAULT;
                desc.BindFlags = D3D11_BIND_DECODER;
                check(device->CreateTexture2D(&desc, nullptr, &upload));
            }
            BYTE *data;
            DWORD size = 0;
            check(buf->Lock(&data, nullptr, &size));
            if (size < ow * oh * 3 / 2) {
                buf->Unlock();
                throw E_INVALIDARG;
            }
            context->UpdateSubresource(upload.Get(), 0, nullptr, data, ow, 0);
            buf->Unlock();
            tex = upload;
        }
        D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC desc{};
        desc.ViewDimension = D3D11_VPIV_DIMENSION_TEXTURE2D;
        desc.Texture2D.ArraySlice = slice;
        ComPtr<ID3D11VideoProcessorInputView> view;
        check(vd->CreateVideoProcessorInputView(tex.Get(), enumerator.Get(), &desc, &view));
        RECT src{0, 0, w, h};
        vc->VideoProcessorSetStreamSourceRect(processor.Get(), 0, TRUE, &src);
        vc->VideoProcessorSetStreamFrameFormat(processor.Get(), 0, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE);
        D3D11_VIDEO_PROCESSOR_STREAM stream{};
        stream.Enable = TRUE;
        stream.pInputSurface = view.Get();
        check(vc->VideoProcessorBlt(processor.Get(), target.Get(), 0, 1, &stream));
        check(swap->Present(0, 0));
        if (!hidden && cursorX >= 0) {
            POINT pos{};
            GetCursorPos(&pos);
            ScreenToClient(canvas, &pos);
            RECT bounds{};
            GetClientRect(canvas, &bounds);
            int x = MulDiv(cursorX, bounds.right - 1, 65535);
            int y = MulDiv(cursorY, bounds.bottom - 1, 65535);
            if (abs(pos.x - x) > 14 || abs(pos.y - y) > 14) {
                HDC dc = GetDC(canvas);
                DrawIconEx(dc, x, y, LoadCursorW(nullptr, MAKEINTRESOURCEW(32512)), 22, 22, 0, nullptr,
                           DI_NORMAL);
                ReleaseDC(canvas, dc);
            }
        }
    }
    int feed(const unsigned char *data, int n) {
        ComPtr<IMFMediaBuffer> b;
        check(MFCreateMemoryBuffer(n, &b));
        BYTE *dst;
        check(b->Lock(&dst, nullptr, nullptr));
        memcpy(dst, data, n);
        b->Unlock();
        b->SetCurrentLength(n);
        ComPtr<IMFSample> input;
        check(MFCreateSample(&input));
        input->AddBuffer(b.Get());
        input->SetSampleTime(number++ * 666667);
        input->SetSampleDuration(666667);
        check(mft->ProcessInput(0, input.Get(), 0));
        int frames = 0;
        for (int i = 0; i < 8; i++) {
            MFT_OUTPUT_STREAM_INFO info{};
            check(mft->GetOutputStreamInfo(0, &info));
            MFT_OUTPUT_DATA_BUFFER out{};
            ComPtr<IMFSample> owned;
            if (!(info.dwFlags & MFT_OUTPUT_STREAM_PROVIDES_SAMPLES)) {
                ComPtr<IMFMediaBuffer> raw;
                check(MFCreateMemoryBuffer(info.cbSize, &raw));
                check(MFCreateSample(&owned));
                owned->AddBuffer(raw.Get());
                out.pSample = owned.Get();
            }
            DWORD flags = 0;
            auto hr = mft->ProcessOutput(0, 1, &out, &flags);
            if (!owned && out.pSample)
                owned.Attach(out.pSample);
            if (out.pEvents)
                out.pEvents->Release();
            if (hr == MF_E_TRANSFORM_NEED_MORE_INPUT)
                break;
            if (hr == MF_E_TRANSFORM_STREAM_CHANGE) {
                outputType();
                continue;
            }
            check(hr);
            if (owned) {
                present(owned.Get());
                frames++;
            }
        }
        return frames ? (dxva ? 2 : 1) : 0;
    }
};
std::unique_ptr<Decoder> dec;
void layout() {
    RECT r{};
    GetClientRect(window, &r);
    if (!r.right || r.bottom < 58)
        return;
    double factor = std::min(double(r.right) / layoutWidth, double(r.bottom - 50) / layoutHeight);
    int width = int(layoutWidth * factor), height = int(layoutHeight * factor), x = (r.right - width) / 2,
        y = 50 + (r.bottom - 50 - height) / 2;
    area = {x, y, x + width, y + height};
    MoveWindow(canvas, x, y, width, height, TRUE);
    int offset = 10;
    for (HWND tab : tabs) {
        MoveWindow(tab, offset, 9, 96, 32, TRUE);
        offset += 102;
    }
    MoveWindow(status, offset + 12, 16, std::max<int>(0, r.right - offset - 15), 23, TRUE);
}
void fullscreen() {
    if (!full) {
        GetWindowRect(window, &normal);
        MONITORINFO mi{sizeof(mi)};
        GetMonitorInfoW(MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST), &mi);
        auto r = mi.rcMonitor;
        SetWindowLongPtrW(window, GWL_STYLE, WS_POPUP | WS_VISIBLE | WS_CLIPCHILDREN);
        SetWindowPos(window, nullptr, r.left, r.top, r.right - r.left, r.bottom - r.top,
                     SWP_FRAMECHANGED | SWP_NOZORDER);
    } else {
        SetWindowLongPtrW(window, GWL_STYLE, WS_OVERLAPPEDWINDOW | WS_VISIBLE | WS_CLIPCHILDREN);
        SetWindowPos(window, nullptr, normal.left, normal.top, normal.right - normal.left,
                     normal.bottom - normal.top, SWP_FRAMECHANGED | SWP_NOZORDER);
    }
    full = !full;
}
LRESULT CALLBACK proc(HWND hwnd, UINT m, WPARAM wp, LPARAM lp) {
    if (m == ChangeView) {
        layoutWidth = std::clamp(int(wp), 1, 1920);
        layoutHeight = std::clamp(int(lp), 1, 1080);
        layout();
        return 0;
    }
    if (m == UpdateStatus) {
        allow = wp != 0;
        std::wstring t = allow ? L"  正在控制显示器 " + std::to_wstring(wp) : L"  等待画面";
        t += L"    " + std::to_wstring(LOWORD(lp)) + L" fps    " + std::to_wstring(HIWORD(lp)) + L" ms";
        SetWindowTextW(status, t.c_str());
        return 0;
    }
    if (m == Finish) {
        PostQuitMessage(0);
        return 0;
    }
    if (m == WM_ENTERSIZEMOVE) {
        dragStart = GetTickCount64();
        emit({4});
        emit({5});
    }
    if (m == WM_EXITSIZEMOVE && dragStart) {
        emit({6, int(GetTickCount64() - dragStart)});
        dragStart = 0;
    }
    if (m == WM_CLOSE) {
        running = false;
        return 0;
    }
    if (m == WM_SIZE && canvas) {
        layout();
        return 0;
    }
    if (m == WM_COMMAND) {
        int idx = LOWORD(wp);
        SetFocus(hwnd);
        if (idx >= 100 && idx < 150) {
            emit({4});
            emit({3, idx - 100});
        }
        if (idx == 200)
            fullscreen();
        if (idx == 201)
            running = false;
        return 0;
    }
    if (m == WM_KILLFOCUS || m == WM_CANCELMODE) {
        emit({4});
    }
    if ((m == WM_KEYDOWN || m == WM_SYSKEYDOWN || m == WM_KEYUP || m == WM_SYSKEYUP)) {
        bool down = m == WM_KEYDOWN || m == WM_SYSKEYDOWN;
        if (wp == VK_F11) {
            if (down && !(lp & (1 << 30)))
                fullscreen();
            return 0;
        }
        if (wp == VK_ESCAPE && full) {
            if (down)
                fullscreen();
            return 0;
        }
        if (wp == VK_F4 && (lp & (1 << 29))) {
            running = false;
            return 0;
        }
        if (allow)
            emit({2, int((lp >> 16) & 511), down});
        return 0;
    }
    if (m >= WM_MOUSEFIRST && m <= WM_MOUSELAST && allow && !dragStart) {
        POINT p{GET_X_LPARAM(lp), GET_Y_LPARAM(lp)};
        if (m == WM_MOUSEWHEEL || m == WM_MOUSEHWHEEL)
            ScreenToClient(hwnd, &p);
        int btn = 0;
        bool down = false;
        switch (m) {
        case WM_LBUTTONDOWN:
        case WM_LBUTTONUP:
            btn = 1;
            down = m == WM_LBUTTONDOWN;
            break;
        case WM_MBUTTONDOWN:
        case WM_MBUTTONUP:
            btn = 2;
            down = m == WM_MBUTTONDOWN;
            break;
        case WM_RBUTTONDOWN:
        case WM_RBUTTONUP:
            btn = 3;
            down = m == WM_RBUTTONDOWN;
            break;
        case WM_MOUSEWHEEL:
            btn = GET_WHEEL_DELTA_WPARAM(wp) > 0 ? 4 : 5;
            down = true;
            break;
        case WM_MOUSEHWHEEL:
            btn = GET_WHEEL_DELTA_WPARAM(wp) > 0 ? 7 : 6;
            down = true;
            break;
        case WM_MOUSEMOVE:
            break;
        default:
            return 0;
        }
        if (!PtInRect(&area, p)) {
            if (!down && btn) {
                emit({4});
                ReleaseCapture();
            }
            return 0;
        }
        if (btn && btn <= 3) {
            if (down) {
                SetFocus(hwnd);
                SetCapture(hwnd);
            } else
                ReleaseCapture();
        }
        emit({1, int((p.x - area.left) * 65535 / std::max(1L, area.right - area.left - 1)),
              int((p.y - area.top) * 65535 / std::max(1L, area.bottom - area.top - 1)), btn, down});
        return 0;
    }
    return DefWindowProcW(hwnd, m, wp, lp);
}
int createWindow(int count, int dual) {
    try {
        WNDCLASSW wc{};
        wc.lpfnWndProc = proc;
        wc.hInstance = GetModuleHandleW(nullptr);
        wc.hCursor = LoadCursorW(nullptr, MAKEINTRESOURCEW(32512));
        wc.hbrBackground = CreateSolidBrush(RGB(22, 31, 48));
        wc.lpszClassName = L"MiniRemoteNative";
        RegisterClassW(&wc);
        window = CreateWindowW(wc.lpszClassName, L"mini-remote", WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
                               CW_USEDEFAULT, CW_USEDEFAULT, 1240, 790, nullptr, nullptr, wc.hInstance,
                               nullptr);
        if (!window)
            return -1;
        canvas = CreateWindowW(L"STATIC", L"", WS_CHILD | WS_VISIBLE | WS_DISABLED, 0, 0, 1, 1, window,
                               nullptr, nullptr, nullptr);
        if (!canvas)
            return -1;
        auto add = [](const wchar_t *label, int id) {
            auto btn = CreateWindowW(L"BUTTON", label, WS_CHILD | WS_VISIBLE | BS_PUSHBUTTON, 0, 0, 0, 0,
                                     window, (HMENU)(INT_PTR)id, nullptr, nullptr);
            SendMessageW(btn, WM_SETFONT, (WPARAM)GetStockObject(DEFAULT_GUI_FONT), TRUE);
            tabs.push_back(btn);
        };
        for (int i = 1; i <= count; i++)
            add((L"显示器 " + std::to_wstring(i)).c_str(), 100 + i);
        if (dual)
            add(L"双屏并排", 100);
        add(L"全屏 F11", 200);
        add(L"断开", 201);
        status = CreateWindowW(L"STATIC", L" 连接中", WS_CHILD | WS_VISIBLE | SS_LEFT, 0, 0, 0, 0, window,
                               nullptr, nullptr, nullptr);
        SendMessageW(status, WM_SETFONT, (WPARAM)GetStockObject(DEFAULT_GUI_FONT), TRUE);
        layout();
        if (!hidden)
            ShowWindow(window, SW_SHOW);
        return 0;
    } catch (HRESULT hr) {
        return hr;
    }
}
// DefWindowProc runs a nested loop during move/size, menu tracking and modal
// dialogs. It must never own the WebRTC pump, heartbeat or decoder.
void runUi(int count, int dual, std::promise<int> ready) {
    auto result = createWindow(count, dual);
    ready.set_value(result);
    if (result < 0)
        return;
    MSG msg{};
    while (GetMessageW(&msg, nullptr, 0, 0) > 0) {
        TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
    running = false;
    DestroyWindow(window);
}
} // namespace
extern "C" int viewer_init(int count, int dual, int headless) {
    hidden = headless;
    SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    HRESULT hr = CoInitializeEx(nullptr, COINIT_MULTITHREADED);
    if (FAILED(hr))
        return hr;
    hr = MFStartup(MF_VERSION);
    if (FAILED(hr)) {
        CoUninitialize();
        return hr;
    }
    std::promise<int> ready;
    auto result = ready.get_future();
    try {
        uiThread = std::thread(runUi, count, dual, std::move(ready));
        hr = result.get();
    } catch (...) {
        hr = E_FAIL;
    }
    if (FAILED(hr)) {
        if (uiThread.joinable())
            uiThread.join();
        MFShutdown();
        CoUninitialize();
    }
    return hr;
}
extern "C" int viewer_size(int width, int height) {
    w = width;
    h = height;
    cursorX = -1;
    PostMessageW(window, ChangeView, w, h);
    dec.reset();
    try {
        try {
            dec = std::make_unique<Decoder>();
            dec->setup(true);
        } catch (HRESULT) {
            dec.reset();
            dec = std::make_unique<Decoder>();
            dec->setup(false);
        }
        return 0;
    } catch (HRESULT hr) {
        return hr;
    }
}
extern "C" int viewer_frame(const unsigned char *b, int n) {
    try {
        return dec->feed(b, n);
    } catch (HRESULT hr) {
        return hr;
    }
}
extern "C" void viewer_cursor(int x, int y) {
    cursorX = x;
    cursorY = y;
}
extern "C" void viewer_status(int id, int fps, int rtt, int active) {
    PostMessageW(window, UpdateStatus, active ? id : 0, MAKELPARAM(fps, rtt));
}
extern "C" int viewer_poll(Event *out) {
    std::lock_guard<std::mutex> guard(eventLock);
    if (!running)
        return -1;
    if (events.empty())
        return 0;
    *out = events.front();
    events.pop_front();
    return 1;
}
extern "C" void viewer_stop() {
    dec.reset();
    PostMessageW(window, WM_CANCELMODE, 0, 0);
    PostMessageW(window, Finish, 0, 0);
    if (uiThread.joinable())
        uiThread.join();
    MFShutdown();
    CoUninitialize();
}
