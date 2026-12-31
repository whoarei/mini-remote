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
#include "short_wait.hpp"
#include <mutex>
#include <thread>
#include <gdiplus.h>
#include <cmath>
#include "desktop_scaler.hpp"
#include "view_geometry.hpp"
#include "taskbar.hpp"
#include "viewer_cursor.hpp"
#include "drop_files.hpp"
using Microsoft::WRL::ComPtr;
namespace {
void check(HRESULT hr) {
    if (FAILED(hr))
        throw hr;
}
struct Event {
    int type, a, b, c, d;
    uint32_t version;
};
uint32_t inputVersion = 0;
std::deque<Event> events;
std::mutex eventLock;
// The UI and command readers can outlive an individual decoder.
short_wait::Handle eventReady{CreateEventW(nullptr, FALSE, FALSE, nullptr)};
void wakeViewer() {
    if (eventReady)
        SetEvent(eventReady.get());
}
desktop::Preferences preferences{};
std::mutex cropLock;
desktop::Crop currentCrop{};
std::thread uiThread;
std::atomic<bool> running{true};
constexpr UINT ChangeView = WM_APP + 1, UpdateStatus = WM_APP + 2, Finish = WM_APP + 3;
constexpr UINT UpdateAudio = WM_APP + 4, UpdateTheme = WM_APP + 5;
constexpr UINT UpdateDesktop = WM_APP + 6;
constexpr UINT UpdatePointer = WM_APP + 7;
constexpr UINT UpdateControl = WM_APP + 8;
constexpr UINT UpdateVirtual = WM_APP + 9;
constexpr UINT ClipboardNotice = WM_APP + 10;
constexpr UINT ClipboardMode = WM_APP + 11;
constexpr UINT DriverResult = WM_APP + 13;
std::mutex clipboardNoticeLock;
std::wstring pendingClipboardNotice;
struct SoundMenu {
    int generation = 0, selected = -2;
    std::wstring current = L"远端未提供声音";
    std::vector<std::wstring> names;
};
std::mutex soundLock;
SoundMenu pendingSound;
std::mutex themeLock;
std::wstring pendingIcon;
DWORD pendingAccent = 0x92baff;
void emit(Event e) {
    e.version = inputVersion;
    std::lock_guard<std::mutex> guard(eventLock);
    if (e.type == 1 && e.c == 0 && !events.empty() && events.back().type == 1 && events.back().c == 0)
        events.pop_back();
    if (events.size() < 512)
        events.push_back(e);
    else {
        events.clear();
        events.push_back({4});
    }
    wakeViewer();
}
HWND window = nullptr, canvas = nullptr, viewport = nullptr, dock = nullptr;
std::wstring clientId, clientAddress, clientTitle = L"mini-remote · 远程桌面";
RECT area = {};
int w = 1920, h = 1080, cursorX = -1, cursorY = -1, frameRate = 30;
// Only the UI thread touches the layout and HWND state. The decoder owns w/h.
int layoutWidth = 1920, layoutHeight = 1080;
bool full = false, hidden = false, allow = false;
ULONGLONG dragStart = 0;
WINDOWPLACEMENT normal{sizeof(WINDOWPLACEMENT)};
// The HEVC extension can be installed independently of Windows. Use the
// registered synchronous decoder, which can in turn use D3D11 acceleration.
ComPtr<IMFTransform> hevcDecoder() {
    MFT_REGISTER_TYPE_INFO input{MFMediaType_Video, MFVideoFormat_HEVC};
    IMFActivate **items = nullptr;
    UINT32 count = 0;
    ComPtr<IMFTransform> decoder;
    if (SUCCEEDED(MFTEnumEx(MFT_CATEGORY_VIDEO_DECODER,
                            MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_LOCALMFT | MFT_ENUM_FLAG_SORTANDFILTER,
                            &input, nullptr, &items, &count))) {
        for (UINT32 i = 0; i < count; ++i) {
            if (!decoder)
                items[i]->ActivateObject(IID_PPV_ARGS(&decoder));
            items[i]->Release();
        }
        CoTaskMemFree(items);
    }
    return decoder;
}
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
    desktop::Scaler scaler;
    ComPtr<ID3D11Texture2D> upload, probeRows;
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
            if (ow < UINT(w) || oh < UINT(h) || ow > 4096 || oh > ((UINT(h) + 127u) & ~127u))
                throw E_INVALIDARG;
            upload.Reset();
            return;
        }
    }
    void setup(bool hardware, bool hevc) {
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
        desc.InputFrameRate = desc.OutputFrameRate = {UINT(frameRate), 1};
        desc.Usage = D3D11_VIDEO_USAGE_PLAYBACK_NORMAL;
        check(vd->CreateVideoProcessorEnumerator(&desc, &enumerator));
        check(vd->CreateVideoProcessor(enumerator.Get(), 0, &processor));
        D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC out{};
        out.ViewDimension = D3D11_VPOV_DIMENSION_TEXTURE2D;
        auto rgb = scaler.setup(device.Get(), w, h);
        check(vd->CreateVideoProcessorOutputView(rgb, enumerator.Get(), &out, &target));
        vc->VideoProcessorSetStreamAutoProcessingMode(processor.Get(), 0, FALSE);
        if (hevc) {
            mft = hevcDecoder();
            if (!mft)
                throw MF_E_TOPO_CODEC_NOT_FOUND;
        } else {
            check(CoCreateInstance(CLSID_CMSH264DecoderMFT, nullptr, CLSCTX_INPROC_SERVER,
                                   IID_PPV_ARGS(&mft)));
        }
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
        check(in->SetGUID(MF_MT_SUBTYPE, hevc ? MFVideoFormat_HEVC : MFVideoFormat_H264));
        check(MFSetAttributeSize(in.Get(), MF_MT_FRAME_SIZE, w, h));
        check(MFSetAttributeRatio(in.Get(), MF_MT_FRAME_RATE, UINT(frameRate), 1));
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
        vc->VideoProcessorSetStreamDestRect(processor.Get(), 0, TRUE, &src);
        vc->VideoProcessorSetOutputTargetRect(processor.Get(), TRUE, &src);
        vc->VideoProcessorSetStreamFrameFormat(processor.Get(), 0, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE);
        D3D11_VIDEO_PROCESSOR_STREAM stream{};
        stream.Enable = TRUE;
        stream.pInputSurface = view.Get();
        check(vc->VideoProcessorBlt(processor.Get(), target.Get(), 0, 1, &stream));
        RECT bounds{};
        desktop::Crop crop{};
        {
            std::lock_guard<std::mutex> guard(cropLock);
            crop = currentCrop;
        }
        if (!GetClientRect(canvas, &bounds) || bounds.right <= 0 || bounds.bottom <= 0 ||
            UINT(bounds.right) + crop.left > crop.width || UINT(bounds.bottom) + crop.top > crop.height)
            return;
        scaler.render(device.Get(), context.Get(), swap.Get(), bounds.right, bounds.bottom, crop);
        check(swap->Present(0, 0));
        if (!hidden && cursorX >= 0) {
            int x = MulDiv(cursorX, crop.width - 1, 65535) - int(crop.left);
            int y = MulDiv(cursorY, crop.height - 1, 65535) - int(crop.top);
            viewer_cursor_state::snapshot()->draw(canvas, x, y);
        }
    }
    int feed(const unsigned char *data, int n, bool display) {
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
        input->SetSampleTime(number++ * 10000000LL / frameRate);
        input->SetSampleDuration(10000000LL / frameRate);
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
                if (display) {
                    present(owned.Get());
                    frames++;
                }
            }
        }
        return frames ? (dxva ? 2 : 1) : 0;
    }
};
std::unique_ptr<Decoder> dec;
void placeFiles();
#include "viewer_chrome.inc"
using namespace chrome;
#include "viewer_files.inc"
bool pointerInView(POINT p, const RECT &bounds, int screen) {
    if (!allow || !PtInRect(&bounds, p) || !PtInRect(&area, p))
        return false;
    const int id = view ? view : 1 + int(p.x - area.left >= (area.right - area.left) / 2);
    return id == selected && id == screen;
}
HCURSOR localPointer(POINT p, const RECT &bounds, const viewer_cursor_state::Pointer &remote) {
    // A null handle hides the remote echo. Passing it to SetCursor would
    // also hide the operator's own pointer until a new shape arrives.
    if (remote.handle && pointerInView(p, bounds, remote.screen))
        return remote.handle;
    return LoadCursorW(nullptr, MAKEINTRESOURCEW(32512));
}
bool applyPointer(bool client = false) {
    auto next = viewer_cursor_state::snapshot();
    POINT p{};
    bool handled = false;
    if (GetCursorPos(&p)) {
        const bool captured = GetCapture() == window;
        HWND target = client ? window : WindowFromPoint(p);
        bool over = target == window || target == viewport || target == canvas;
        // A delayed shape or status update must leave resize handles alone.
        if (over && !client && !captured)
            over = SendMessageW(window, WM_NCHITTEST, 0, MAKELPARAM(p.x, p.y)) == HTCLIENT;
        if (over || captured) {
            ScreenToClient(window, &p);
            RECT bounds{};
            GetClientRect(viewport, &bounds);
            OffsetRect(&bounds, 0, top());
            if (PtInRect(&bounds, p) || captured) {
                SetCursor(localPointer(p, bounds, *next));
                handled = true;
            }
        }
    }
    viewer_cursor_state::shown = std::move(next);
    return handled;
}
LRESULT CALLBACK proc(HWND hwnd, UINT m, WPARAM wp, LPARAM lp) {
    if (m == WM_DROPFILES) {
        dropFiles(reinterpret_cast<HDROP>(wp));
        return 0;
    }
    if (m == UpdateFiles) {
        {
            std::lock_guard guard(fileLock);
            filesShown = pendingFiles;
        }
        hideFiles = filesShown.active ? 0 : GetTickCount64() + 4400;
        placeFiles();
        return 0;
    }
    if (m == ClipboardMode) {
        clipboardAvailable = wp != 0;
        clipboardKeys = wp >= 2;
        fileDrags = wp == 3;
        InvalidateRect(dock, nullptr, FALSE);
        return 0;
    }
    if (m == ClipboardNotice) {
        {
            std::lock_guard guard(clipboardNoticeLock);
            clipboardNotice = pendingClipboardNotice;
        }
        clipboardUntil = GetTickCount64() + 2600;
        reveal();
        positionDock();
        return 0;
    }
    if (m == DriverResult) {
        if (virtualPanel.needsDriver() && virtualPanel.epoch == uint32_t(wp) && inputMode == Owner) {
            virtualPanel.driverNote = int(lp);
            virtualPanel.guide = false;
            InvalidateRect(dock,nullptr,FALSE);
        }
        return 0;
    }
    if (m == UpdateVirtual) {
        const auto previous = virtualPanel;
        virtualPanel = {};
        if ((LOWORD(wp) || (HIWORD(lp) & 12)) && inputMode == Owner) {
            virtualPanel.epoch = uint32_t(uint64_t(lp) >> 32);
            virtualPanel.kind = (HIWORD(lp) >> 2) & 3;
            virtualPanel.keep = (HIWORD(lp) & 16) != 0;
            virtualPanel.slot = (HIWORD(lp) >> 5) & 3;
            virtualPanel.present = (HIWORD(lp) >> 7) & 7;
            virtualPanel.canCreate = (HIWORD(lp) & 1024) != 0;
            virtualPanel.display = 1 + ((HIWORD(lp) >> 11) & 15);
            virtualPanel.paced = (HIWORD(lp) & 32768) != 0;
            virtualPanel.width = LOWORD(wp);
            virtualPanel.height = HIWORD(wp);
            virtualPanel.hz = LOWORD(lp);
            virtualPanel.failed = (HIWORD(lp) & 2) != 0;
            if (previous.epoch == virtualPanel.epoch && previous.width == virtualPanel.width &&
                previous.height == virtualPanel.height && previous.hz == virtualPanel.hz &&
                previous.slot && previous.slot == virtualPanel.slot && virtualPanel.kind == previous.kind) {
                // Changing the exit policy leaves pending resolution edits intact.
                virtualPanel.ratio = previous.ratio;
                virtualPanel.set(previous.x, previous.y, previous.rate);
            } else {
                virtualPanel.set(virtualPanel.width, virtualPanel.height, virtualPanel.hz);
            }
            virtualPanel.page = previous.page;
            if (HIWORD(lp) & 1) {
                resetInput();
                emit({4});
                // A fresh video format can repeat the same trial under a new epoch.
                virtualPanel.deadline = previous.deadline ? previous.deadline : GetTickCount64() + 15000;
                virtualPanel.page = true;
                displayPage = collapsed = false;
                menu = Preset;
            }
        }
        if (previous.deadline && !virtualPanel.deadline)
            menu = 0;
        positionDock();
        return 0;
    }
    if (m == UpdateControl) {
        const auto version = uint32_t(uint64_t(wp) >> 32);
        const int mode = LOWORD(wp);
        const bool granted = mode == Owner && mouseGate.claiming;
        const bool lost = inputMode == Owner && mode != Owner;
        if (version != inputVersion || mode != inputMode) {
            virtualPanel.confirming = false;
            const auto before = mouseGate;
            resetInput();
            if (granted) {
                mouseGate.active = mouseGate.waitMotion = true;
                mouseGate.lastX = before.lastX;
                mouseGate.lastY = before.lastY;
            }
        }
        inputMode = mode;
        inputVersion = version;
        inputOwner = uint64_t(lp);
        if (lost) {
            if (virtualPanel.deadline)
                menu = 0;
            virtualPanel = {};
            reveal();
        }
        if (mode == Watch || lost)
            positionDock();
        else
            InvalidateRect(dock, nullptr, FALSE);
        redrawTitle();
        return 0;
    }
    if (m == UpdatePointer) {
        applyPointer();
        return 0;
    }
    if (m == WM_SETCURSOR && LOWORD(lp) == HTCLIENT && viewport &&
        (HWND(wp) == hwnd || HWND(wp) == viewport || HWND(wp) == canvas) && applyPointer(true))
        return TRUE;
    if (m == WM_MOUSEMOVE && GetCapture() == hwnd)
        applyPointer();
    if (m == WM_NCCALCSIZE && wp) {
        if (IsZoomed(hwnd) && !full) {
            // During a cross-monitor move the HWND still belongs to the previous display.
            auto &proposed = reinterpret_cast<NCCALCSIZE_PARAMS *>(lp)->rgrc[0];
            MONITORINFO info{sizeof(info)};
            if (GetMonitorInfoW(MonitorFromRect(&proposed, MONITOR_DEFAULTTONEAREST), &info))
                proposed = info.rcWork;
        }
        return 0;
    }
    if (m == WM_GETMINMAXINFO) {
        auto limits = reinterpret_cast<MINMAXINFO *>(lp);
        limits->ptMinTrackSize = {px(552), px(310)};
        return 0;
    }
    if (m == WM_DPICHANGED) {
        dpi = HIWORD(wp);
        auto r = reinterpret_cast<RECT *>(lp);
        SetWindowPos(hwnd, nullptr, r->left, r->top, r->right - r->left, r->bottom - r->top,
                     SWP_NOZORDER | SWP_NOACTIVATE);
        layout();
        return 0;
    }
    if (m == WM_PAINT) {
        paint(hwnd, top(), title);
        return 0;
    }
    if (m == WM_ERASEBKGND)
        return 1;
    if (m == WM_TIMER) {
        if (hideFiles && GetTickCount64() >= hideFiles)
            dismissFiles();
        if (wp == 2)
            followEdge();
        else
            timer();
        return 0;
    }
    if (m == WM_NCHITTEST && !full) {
        RECT r;
        GetClientRect(hwnd, &r);
        POINT p{GET_X_LPARAM(lp), GET_Y_LPARAM(lp)};
        ScreenToClient(hwnd, &p);
        int edge = px(5);
        if (!IsZoomed(hwnd)) {
            bool l = p.x < edge, rgt = p.x >= r.right - edge;
            if (p.y < edge)
                return l ? HTTOPLEFT : rgt ? HTTOPRIGHT : HTTOP;
            if (p.y >= r.bottom - edge)
                return l ? HTBOTTOMLEFT : rgt ? HTBOTTOMRIGHT : HTBOTTOM;
            if (l)
                return HTLEFT;
            if (rgt)
                return HTRIGHT;
        }
        if (p.y < top() && !hitTitle(dip(p.x), dip(r.right)))
            return HTCAPTION;
        return HTCLIENT;
    }
    if (m == WM_MOUSELEAVE || m == WM_NCMOUSEMOVE)
        leaveImage();
    if (m == WM_MOUSELEAVE && titleHover) {
        titleHover = 0;
        redrawTitle();
    }
    if (m >= WM_MOUSEFIRST && m <= WM_MOUSELAST && m != WM_MOUSEWHEEL && m != WM_MOUSEHWHEEL) {
        RECT r;
        GetClientRect(hwnd, &r);
        int hit = GET_Y_LPARAM(lp) < top() ? hitTitle(dip(GET_X_LPARAM(lp)), dip(r.right)) : 0;
        if (titleHover != hit) {
            titleHover = hit;
            redrawTitle();
            leave(hwnd);
        }
        if (m == WM_LBUTTONDOWN && menu) {
            if (virtualPanel.deadline) return 0;
            menu = 0;
            positionDock();
            return 0;
        }
        if (hit && GetCapture() != hwnd) {
            if (m == WM_LBUTTONDOWN)
                action(hit);
            return 0;
        }
    }
    if (m == UpdateDesktop) {
        resetInput();
        virtualPanel = {};
        allow = viewReady = false;
        switchingDesktop = true;
        menu = 0;
        applyPointer();
        if (wp) {
            chrome::count = int(wp);
            chrome::dual = lp != 0;
            positionDock();
        }
        ShowWindow(canvas, SW_HIDE);
        redrawTitle();
        return 0;
    }
    if (m == ChangeView) {
        resetInput();
        layoutWidth = std::clamp(int(LOWORD(wp)), 1, 3840);
        layoutHeight = std::clamp(int(HIWORD(wp)), 1, 2160);
        int next = LOWORD(lp);
        if (!viewReady || next != view) {
            panX =
                zoomPermille && next == 0 && selected == 2 ? MulDiv(layoutWidth, zoomPermille, 2000) : 0;
            panY = 0;
        }
        viewReady = true;
        view = next;
        quality = std::min(3, int(HIWORD(lp)));
        targetFps = int((uint64_t(lp) >> 32) & 255);
        targetMbps = int((uint64_t(lp) >> 40) & 255);
        allow = false;
        if (!settingsPanel())
            menu = 0;
        layout();
        emit({8, pixelPerfect(), shownWidth, shownHeight});
        noteSettings();
        return 0;
    }
    if (m == UpdateTheme) {
        std::wstring file;
        DWORD color;
        {
            std::lock_guard guard(themeLock);
            file = pendingIcon;
            color = pendingAccent;
        }
        applyTheme(hwnd, color, file.c_str());
        return 0;
    }
    if (m == WM_NCDESTROY && themeIcon) {
        SetClassLongPtrW(hwnd, GCLP_HICON, 0);
        SetClassLongPtrW(hwnd, GCLP_HICONSM, 0);
        DestroyIcon(themeIcon);
        themeIcon = nullptr;
    }
    if (m == UpdateStatus) {
        if (switchingDesktop && LOWORD(wp) && viewReady) {
            switchingDesktop = false;
            ShowWindow(canvas, SW_SHOWNOACTIVATE);
        }
        updateStatus(wp, lp);
        applyPointer();
        return 0;
    }
    if (m == UpdateAudio) {
        std::lock_guard guard(soundLock);
        sound = pendingSound;
        InvalidateRect(dock, nullptr, FALSE);
        return 0;
    }
    if (m == Finish) {
        PostQuitMessage(0);
        return 0;
    }
    if (m == WM_ENTERSIZEMOVE) {
        resetInput();
        dragStart = GetTickCount64();
        emit({4});
        emit({5});
    }
    if (m == WM_EXITSIZEMOVE && dragStart) {
        emit({6, int(GetTickCount64() - dragStart)});
        emit({8, pixelPerfect(), shownWidth, shownHeight});
        dragStart = 0;
    }
    if (m == WM_CLOSE) {
        running = false;
        return 0;
    }
    if ((m == WM_MOVE || m == WM_SIZE) && canvas && !full && !IsIconic(hwnd)) {
        preferences.maximized = IsZoomed(hwnd) != FALSE;
        RECT bounds;
        if (!preferences.maximized && GetWindowRect(hwnd, &bounds)) {
            preferences.x = bounds.left;
            preferences.y = bounds.top;
            preferences.width = dip(bounds.right - bounds.left);
            preferences.height = dip(bounds.bottom - bounds.top);
        }
    }
    if (m == WM_SIZE && canvas) {
        layout();
        return 0;
    }
    if (m == WM_KILLFOCUS || m == WM_CANCELMODE) {
        resetInput();
        std::fill_n(localKeys, 256, false);
        if (!virtualPanel.deadline) menu = 0;
        positionDock();
        emit({4});
    }
    if (m == WM_CAPTURECHANGED && mouseGate.buttons) {
        dragCandidate = false;
        mouseGate = {};
        emit({4});
    }
    if ((m == WM_KEYDOWN || m == WM_SYSKEYDOWN || m == WM_KEYUP || m == WM_SYSKEYUP)) {
        bool down = m == WM_KEYDOWN || m == WM_SYSKEYDOWN;
        if (wp == VK_ESCAPE && down && dragCandidate) {
            dragCandidate = false;
            emit({2, 1, 1});
            emit({2, 1, 0});
            resetInput();
            emit({4});
            return 0;
        }
        if (virtualPanel.key(wp, down)) {
            if (wp == VK_ESCAPE && down)
                positionDock();
            return 0;
        }
        if (zoomKey(wp, lp, down))
            return 0;
        if (wp == VK_ESCAPE && menu) {
            localKeys[VK_ESCAPE] = down;
            menu = 0;
            positionDock();
            return 0;
        }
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
        if (menu || !ownsInput() || !allow) {
            // Consume the matching release even if the user closes the panel first.
            if (wp < 256)
                localKeys[wp] = down;
            return 0;
        }
        if (allow && ownsInput())
            emit({2, int((lp >> 16) & 511), down});
        return 0;
    }
    if (m == WM_MOUSEWHEEL && zoomWheel(wp, lp))
        return 0;
    if (m >= WM_MOUSEFIRST && m <= WM_MOUSELAST && allow && !dragStart && !menu) {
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
        RECT bounds;
        GetClientRect(viewport, &bounds);
        OffsetRect(&bounds, 0, top());
        if (m == WM_MOUSEMOVE)
            leave(hwnd);
        if ((m == WM_MOUSEMOVE || m == WM_LBUTTONUP) && draggingOutside(p)) {
            if (m == WM_MOUSEMOVE) {
                SetCursor(LoadCursorW(nullptr, MAKEINTRESOURCEW(32649)));
            } else {
                // Keep the actual release point in local physical pixels. The
                // server cancels its shell drag before releasing the button.
                ClientToScreen(hwnd, &p);
                resetInput();
                emit({20, 0, selected, p.x, p.y});
            }
            return 0;
        }
        if (!PtInRect(&area, p) || !PtInRect(&bounds, p) ||
            (!hidden && GetForegroundWindow() != hwnd)) {
            if (!down && btn && mouseGate.buttons) {
                resetInput();
                emit({4});
            }
            leaveImage();
            return 0;
        }
        const int x = int((p.x - area.left) * 65535 / std::max(1L, area.right - area.left - 1));
        const int y = int((p.y - area.top) * 65535 / std::max(1L, area.bottom - area.top - 1));
        if (view == 0 && selected != (x < 32768 ? 1 : 2)) {
            leaveImage();
            if (btn == 1 && down && !mouseGate.buttons) {
                resetInput();
                emit({14, x < 32768 ? 1 : 2});
            } else if (btn && !down && mouseGate.buttons) {
                resetInput();
                emit({4});
            }
            return 0;
        }
        if (!ownsInput()) {
            mouseGate.lastX = dip(p.x);
            mouseGate.lastY = dip(p.y);
            if (btn == 1 && down && canClaim()) {
                mouseGate.claiming = true;
                emit({13, 1});
                leave(hwnd);
            } else if (btn && down && btn <= 3)
                reveal();
            return 0;
        }
        const bool wasActive = mouseGate.active;
        if (btn == 0) {
            if (!mouseGate.move(dip(p.x), dip(p.y), GetTickCount64(), preferences.mouseDelay))
                return 0;
        } else if (btn <= 3) {
            const unsigned bit = 1u << btn;
            if (down) {
                leave(hwnd);
                mouseGate.active = true;
                mouseGate.waitMotion = false;
                mouseGate.buttons |= bit;
                dragCandidate = fileDrags && clipboardKeys && btn == 1 && mouseGate.buttons == 2;
                leftPress = p;
                SetFocus(hwnd);
                SetCapture(hwnd);
            } else {
                // A claim, display selection or local menu may have consumed
                // the corresponding press. An orphan up also moves the cursor.
                if (!(mouseGate.buttons & bit))
                    return 0;
                mouseGate.buttons &= ~bit;
                dragCandidate = false;
                if (!mouseGate.buttons)
                    ReleaseCapture();
            }
        } else if (!mouseGate.active) {
            return 0;
        }
        if (wasActive != mouseGate.active)
            InvalidateRect(dock, nullptr, FALSE);
        if (btn && down)
            flushCtrl();
        emit({1, x, y, btn, down});
        return 0;
    }
    return DefWindowProcW(hwnd, m, wp, lp);
}
int createWindow(int displays, int isDual) {
    chrome::count = displays;
    chrome::dual = isDual;
    sharpness = preferences.sharpness;
    pinned = preferences.pinned != 0;
    zoomPermille = preferences.zoomPermille;
    quality = preferences.quality == 4 ? 2 : preferences.quality;
    const bool maximize = preferences.maximized != 0;
    try {
        WNDCLASSW wc{};
        wc.lpfnWndProc = proc;
        wc.hInstance = GetModuleHandleW(nullptr);
        wc.hCursor = LoadCursorW(nullptr, MAKEINTRESOURCEW(32512));
        wc.hbrBackground = CreateSolidBrush(RGB(22, 31, 48));
        wc.lpszClassName = L"MiniRemoteNative";
        dpi = GetDpiForSystem();
        wc.hIcon = LoadIconW(wc.hInstance, MAKEINTRESOURCEW(32512));
        RegisterClassW(&wc);
        wc.lpfnWndProc = viewportProc;
        wc.lpszClassName = L"MiniViewport";
        RegisterClassW(&wc);
        wc.lpfnWndProc = dockProc;
        wc.lpszClassName = L"MiniDock";
        wc.hCursor = LoadCursorW(nullptr, MAKEINTRESOURCEW(32649));
        wc.hbrBackground = nullptr;
        RegisterClassW(&wc);
        wc.lpfnWndProc = filesProc;
        wc.lpszClassName = L"MiniFileProgress";
        RegisterClassW(&wc);
        MONITORINFO monitor{sizeof(monitor)};
        auto target = MonitorFromPoint({preferences.x, preferences.y}, MONITOR_DEFAULTTONULL);
        const bool placed = target && GetMonitorInfoW(target, &monitor);
        RECT room = monitor.rcWork;
        if (!placed && !SystemParametersInfoW(SPI_GETWORKAREA, 0, &room, 0))
            return -1;
        window =
            CreateWindowW(L"MiniRemoteNative", clientTitle.c_str(), WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
                          room.left, room.top, px(552), px(310), nullptr, nullptr, wc.hInstance, nullptr);
        if (!window)
            return -1;
        // Only the created window knows the DPI of the destination monitor.
        dpi = GetDpiForWindow(window);
        int margin = placed ? 0 : px(24);
        int ww = std::min<int>(px(preferences.width), room.right - room.left - margin);
        int hh = std::min<int>(px(preferences.height), room.bottom - room.top - margin);
        int x = placed ? std::clamp<int>(preferences.x, room.left, room.right - ww)
                       : room.left + (room.right - room.left - ww) / 2;
        int y = placed ? std::clamp<int>(preferences.y, room.top, room.bottom - hh)
                       : room.top + (room.bottom - room.top - hh) / 2;
        SetWindowPos(window, nullptr, x, y, ww, hh, SWP_NOZORDER | SWP_FRAMECHANGED);
        preferences.x = x;
        preferences.y = y;
        viewport =
            CreateWindowW(L"MiniViewport", L"", WS_CHILD | WS_VISIBLE | WS_CLIPCHILDREN | WS_CLIPSIBLINGS,
                          0, 0, 1, 1, window, nullptr, wc.hInstance, nullptr);
        canvas = CreateWindowW(L"STATIC", L"", WS_CHILD | WS_VISIBLE | WS_DISABLED, 0, 0, 1, 1, viewport,
                               nullptr, nullptr, nullptr);
        dock = CreateWindowW(L"MiniDock", L"远程操作栏", WS_CHILD | WS_CLIPSIBLINGS, 0, 0, 1, 1, window,
                             nullptr, wc.hInstance, nullptr);
        filePanel = CreateWindowW(L"MiniFileProgress", L"文件传输", WS_CHILD | WS_CLIPSIBLINGS,
                                  0, 0, 1, 1, window, nullptr, wc.hInstance, nullptr);
        if (!canvas || !viewport || !dock || !filePanel)
            return -1;
        DragAcceptFiles(window, TRUE);
        lastTouch = GetTickCount64();
        SetTimer(window, 1, 120, nullptr);
        layout();
        SendMessageW(window, UpdateTheme, 0, 0);
        if (!hidden)
            ShowWindow(window, maximize ? SW_SHOWMAXIMIZED : SW_SHOW);
        return 0;
    } catch (HRESULT hr) {
        return hr;
    }
}
// DefWindowProc runs a nested loop during move/size, menu tracking and modal
// dialogs. It must never own the WebRTC pump, heartbeat or decoder.
void runUi(int count, int dual, std::promise<int> ready) {
    const HRESULT com = CoInitializeEx(nullptr, COINIT_APARTMENTTHREADED);
    struct ComCleanup {
        bool initialized;
        ~ComCleanup() {
            if (initialized)
                CoUninitialize();
        }
    } cleanup{SUCCEEDED(com)};
    Gdiplus::GdiplusStartupInput setup;
    ULONG_PTR token = 0;
    if (Gdiplus::GdiplusStartup(&token, &setup, nullptr) != Gdiplus::Ok) {
        ready.set_value(E_FAIL);
        return;
    }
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
    preferences.sharpness = sharpness;
    preferences.zoomPermille = zoomPermille;
    preferences.pinned = pinned;
    // Keep the user choice (including Auto) separate from the negotiated profile.
    SetCursor(LoadCursorW(nullptr, MAKEINTRESOURCEW(32512)));
    viewer_cursor_state::shown.reset();
    DestroyWindow(window);
    Gdiplus::GdiplusShutdown(token);
}
} // namespace
// Called once before the window thread starts.
extern "C" void viewer_identity(const wchar_t *id, const wchar_t *ip) {
    clientId = id;
    clientAddress = ip;
    clientTitle = L"mini-remote · " + clientId + L" · " + clientAddress;
}
extern "C" int viewer_init(int count, int dual, int headless, const desktop::Preferences *prefs) {
    preferences = *prefs;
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
        desktop::Scaler::prepare();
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
// Called on the session thread before the UI thread starts.
extern "C" void viewer_video_modes(bool supported, bool independent) {
    videoModes = supported;
    independentRates = independent;
}
extern "C" bool viewer_hevc() { return hevcDecoder() != nullptr; }
extern "C" void viewer_desktop(int count, bool dual) {
    PostMessageW(window, UpdateDesktop, count, dual);
}
extern "C" void viewer_virtual(uint32_t epoch, uint16_t width, uint16_t height, uint16_t hz,
                               uint16_t flags) {
    uint64_t data = (uint64_t(epoch) << 32) | (uint64_t(flags) << 16) | hz;
    PostMessageW(window, UpdateVirtual, MAKEWPARAM(width, height), LPARAM(data));
}
extern "C" void viewer_driver_result(uint32_t epoch,int result) {
    PostMessageW(window,DriverResult,epoch,result);
}
extern "C" void viewer_audio(int generation, int selected, const wchar_t *current,
                             const wchar_t *const *names, size_t n) {
    std::lock_guard guard(soundLock);
    pendingSound = {generation, selected, current, {}};
    for (size_t i = 0; i < n; ++i)
        pendingSound.names.emplace_back(names[i]);
    PostMessageW(window, UpdateAudio, 0, 0);
}
extern "C" int viewer_size(int width, int height, int fps, int view, int quality, bool hevc,
                           int mbps = 0) {
    w = width;
    h = height;
    cursorX = -1;
    frameRate = fps;
    PostMessageW(window, ChangeView, MAKEWPARAM(w, h),
                 MAKELPARAM(view, quality) | (LPARAM(fps) << 32) | (LPARAM(mbps) << 40));
    dec.reset();
    try {
        try {
            dec = std::make_unique<Decoder>();
            dec->setup(true, hevc);
        } catch (HRESULT) {
            dec.reset();
            dec = std::make_unique<Decoder>();
            dec->setup(false, hevc);
        }
        return 0;
    } catch (HRESULT hr) {
        return hr;
    }
}
extern "C" int viewer_frame(const unsigned char *b, int n, bool display = true) {
    try {
        return dec->feed(b, n, display);
    } catch (HRESULT hr) {
        return hr;
    }
}
// Read mip zero of the decoded BGRA surface on the decoder thread. This is
// independent of the window, local crop, toolbar, cursor and display scaling.
namespace {
constexpr int ProbeWidth = 64, ProbeHeight = 36;
template <bool probe> int readPixels(unsigned char *dst, int width, int height) {
    if (!dec || !dst || width != w || height != h || w <= 0 || h <= 0)
        return E_INVALIDARG;
    try {
        ComPtr<ID3D11Resource> resource;
        dec->target->GetResource(&resource);
        // Keep just the sampled rows for repeated change detection. A full
        // screenshot is a one-off and shouldn't pin a 4K staging texture.
        ComPtr<ID3D11Texture2D> snapshot;
        auto &staging = probe ? dec->probeRows : snapshot;
        if (!staging) {
            D3D11_TEXTURE2D_DESC desc{};
            desc.Width = w;
            desc.Height = probe ? ProbeHeight : h;
            desc.Format = DXGI_FORMAT_B8G8R8A8_UNORM;
            desc.MipLevels = desc.ArraySize = desc.SampleDesc.Count = 1;
            desc.Usage = D3D11_USAGE_STAGING;
            desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ;
            check(dec->device->CreateTexture2D(&desc, nullptr, &staging));
        }
        if constexpr (probe) {
            for (UINT i = 0; i < ProbeHeight; ++i) {
                UINT y = i * h / ProbeHeight;
                D3D11_BOX row{0, y, 0, UINT(w), y + 1, 1};
                dec->context->CopySubresourceRegion(staging.Get(), 0, 0, i, 0, resource.Get(), 0, &row);
            }
        } else {
            dec->context->CopySubresourceRegion(staging.Get(), 0, 0, 0, 0, resource.Get(), 0, nullptr);
        }
        D3D11_MAPPED_SUBRESOURCE data{};
        check(dec->context->Map(staging.Get(), 0, D3D11_MAP_READ, 0, &data));
        // Match the original integer grid and four-bit RGB values exactly.
        for (int y = 0; y < (probe ? ProbeHeight : h); ++y) {
            auto row = static_cast<const unsigned char *>(data.pData) + y * data.RowPitch;
            for (int x = 0; x < (probe ? ProbeWidth : w); ++x) {
                auto pixel = row + (probe ? x * w / ProbeWidth : x) * 4;
                *dst++ = pixel[2] >> (probe ? 4 : 0);
                *dst++ = pixel[1] >> (probe ? 4 : 0);
                *dst++ = pixel[0] >> (probe ? 4 : 0);
            }
        }
        dec->context->Unmap(staging.Get(), 0);
        return 0;
    } catch (HRESULT hr) {
        return hr;
    }
}
} // namespace
extern "C" int viewer_rgb(unsigned char *dst, int width, int height) {
    return readPixels<false>(dst, width, height);
}
extern "C" int viewer_probe(unsigned char *dst, int capacity, int width, int height) {
    if (capacity != ProbeWidth * ProbeHeight * 3)
        return E_INVALIDARG;
    return readPixels<true>(dst, width, height);
}
extern "C" void viewer_cursor(int x, int y) {
    cursorX = x;
    cursorY = y;
}
extern "C" void viewer_shape(int screen, int kind, int width, int height, int x, int y,
                             const BYTE *rgba) {
    auto p = std::make_shared<viewer_cursor_state::Pointer>();
    p->screen = screen;
    p->load(kind, width, height, x, y, rgba);
    {
        std::lock_guard guard(viewer_cursor_state::lock);
        viewer_cursor_state::pending = std::move(p);
    }
    PostMessageW(window, UpdatePointer, 0, 0);
}
extern "C" bool apply_taskbar_icon(HWND hwnd, const wchar_t *file) {
    return taskbar::apply(hwnd, file);
}
extern "C" void viewer_theme(uint32_t rgb, const wchar_t *file) {
    std::lock_guard guard(themeLock);
    pendingAccent = rgb;
    pendingIcon = file;
    if (window)
        PostMessageW(window, UpdateTheme, 0, 0);
}
extern "C" void viewer_status(int id, int fps, int rtt, int active, uint32_t kbps) {
    PostMessageW(window, UpdateStatus, MAKEWPARAM(active ? id : 0, fps),
                 LPARAM((uint64_t(kbps) << 16) | uint16_t(rtt)));
}
extern "C" void viewer_control(int mode, uint32_t version, uint64_t owner) {
    PostMessageW(window, UpdateControl, WPARAM((uint64_t(version) << 32) | uint32_t(mode)), LPARAM(owner));
}
extern "C" bool viewer_foreground() { return window && GetForegroundWindow() == window; }
extern "C" void viewer_clipboard_mode(unsigned mode) {
    PostMessageW(window, ClipboardMode, mode, 0);
}
extern "C" size_t viewer_drop(int ticket, wchar_t *names, size_t cap) {
    std::lock_guard guard(fileLock);
    if (ticket != dropTicket || pendingDrop.size() > cap)
        return 0;
    const size_t n = pendingDrop.size();
    std::copy(pendingDrop.begin(), pendingDrop.end(), names);
    pendingDrop.clear();
    return n;
}
extern "C" void viewer_files(const wchar_t *title, const wchar_t *detail, int percent, bool active,
                            bool failed) {
    std::lock_guard guard(fileLock);
    pendingFiles = {title, detail, percent, active, failed};
    PostMessageW(window, UpdateFiles, 0, 0);
}
extern "C" void viewer_clipboard(const wchar_t *message) {
    std::lock_guard guard(clipboardNoticeLock);
    pendingClipboardNotice = message;
    PostMessageW(window, ClipboardNotice, 0, 0);
}
extern "C" HANDLE viewer_wake() { return eventReady.get(); }
extern "C" void viewer_notify() { wakeViewer(); }
extern "C" bool viewer_pending() {
    std::lock_guard guard(eventLock);
    return !running || !events.empty();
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
extern "C" void viewer_stop(desktop::Preferences *prefs) {
    dec.reset();
    PostMessageW(window, WM_CANCELMODE, 0, 0);
    PostMessageW(window, Finish, 0, 0);
    if (uiThread.joinable())
        uiThread.join();
    *prefs = preferences;
    MFShutdown();
    CoUninitialize();
}
