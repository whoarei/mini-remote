#pragma once
#include <d3d11.h>
#include <dxgi1_2.h>
#include <wrl/client.h>
#include <algorithm>
#include <cstdint>
#include <cstring>
#include "desktop_nv12.hpp"
#pragma comment(lib, "d3d11.lib")
#pragma comment(lib, "dxgi.lib")

// Each encoder and its D3D11 immediate context are used by one thread. No GPU
// handle or pixel buffer ever crosses the local service pipe.
namespace desktop_capture {
using Microsoft::WRL::ComPtr;

struct Region {
    int x, y, sw, sh, w, h;
    bool scaled() const { return w != sw || h != sh; }
    bool matches(const DXGI_OUTPUT_DESC &d) const {
        const RECT &r = d.DesktopCoordinates;
        return d.AttachedToDesktop && d.Rotation == DXGI_MODE_ROTATION_IDENTITY && r.left == x &&
               r.top == y && r.right - r.left == sw && r.bottom - r.top == sh;
    }
};

enum class Backend : unsigned { Gdi, Bgra, Nv12 };

struct Image {
    const BYTE *data = nullptr;
    UINT pitch = 0;
    Backend backend = Backend::Gdi;
    bool repeat = false;

    void toNv12(BYTE *out, int width, int height) const {
        if (backend != Backend::Nv12) {
            desktop_nv12::convert(data, out, width, height, pitch);
        } else {
            // The chroma plane starts at RowPitch * height, even on adapters
            // that pad the end of each row.
            for (int y = 0; y < height * 3 / 2; ++y)
                std::memcpy(out + size_t(y) * width, data + size_t(y) * pitch, width);
        }
    }
};

// Scope the HRESULT early returns to this header, independently of the
// encoder's bool-returning CHECK macro.
#define MR_DUP_TRY(call)                                                                                 \
    do {                                                                                                 \
        const HRESULT status_ = (call);                                                                  \
        if (FAILED(status_))                                                                             \
            return status_;                                                                              \
    } while (0)

// Only a downscaled output needs the hardware video processor. Native BGRA
// takes the original integer conversion path without an intermediate copy.
class Scaler {
    ComPtr<ID3D11VideoDevice> device;
    ComPtr<ID3D11VideoContext> context;
    ComPtr<ID3D11VideoProcessorEnumerator> formats;
    ComPtr<ID3D11VideoProcessor> processor;
    ComPtr<ID3D11Texture2D> output;
    ComPtr<ID3D11VideoProcessorOutputView> view;
    UINT frame = 0;

  public:
    HRESULT init(ID3D11Device *dev, ID3D11DeviceContext *ctx, const Region &r, UINT fps) {
        MR_DUP_TRY(dev->QueryInterface(IID_PPV_ARGS(&device)));
        MR_DUP_TRY(ctx->QueryInterface(IID_PPV_ARGS(&context)));
        D3D11_VIDEO_PROCESSOR_CONTENT_DESC desc{};
        desc.InputFrameFormat = D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE;
        desc.InputFrameRate = desc.OutputFrameRate = {fps, 1};
        desc.InputWidth = r.sw;
        desc.InputHeight = r.sh;
        desc.OutputWidth = r.w;
        desc.OutputHeight = r.h;
        desc.Usage = D3D11_VIDEO_USAGE_PLAYBACK_NORMAL;
        MR_DUP_TRY(device->CreateVideoProcessorEnumerator(&desc, &formats));
        UINT in = 0, out = 0;
        MR_DUP_TRY(formats->CheckVideoProcessorFormat(DXGI_FORMAT_B8G8R8A8_UNORM, &in));
        MR_DUP_TRY(formats->CheckVideoProcessorFormat(DXGI_FORMAT_NV12, &out));
        if (!(in & D3D11_VIDEO_PROCESSOR_FORMAT_SUPPORT_INPUT) ||
            !(out & D3D11_VIDEO_PROCESSOR_FORMAT_SUPPORT_OUTPUT))
            return DXGI_ERROR_UNSUPPORTED;
        MR_DUP_TRY(device->CreateVideoProcessor(formats.Get(), 0, &processor));
        D3D11_TEXTURE2D_DESC texture{};
        texture.Width = r.w;
        texture.Height = r.h;
        texture.MipLevels = texture.ArraySize = texture.SampleDesc.Count = 1;
        texture.Format = DXGI_FORMAT_NV12;
        texture.BindFlags = D3D11_BIND_RENDER_TARGET;
        MR_DUP_TRY(dev->CreateTexture2D(&texture, nullptr, &output));
        D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC target{};
        target.ViewDimension = D3D11_VPOV_DIMENSION_TEXTURE2D;
        MR_DUP_TRY(device->CreateVideoProcessorOutputView(output.Get(), formats.Get(), &target, &view));

        const RECT from{0, 0, r.sw, r.sh}, to{0, 0, r.w, r.h};
        context->VideoProcessorSetStreamSourceRect(processor.Get(), 0, TRUE, &from);
        context->VideoProcessorSetStreamDestRect(processor.Get(), 0, TRUE, &to);
        context->VideoProcessorSetOutputTargetRect(processor.Get(), TRUE, &to);
        context->VideoProcessorSetStreamFrameFormat(processor.Get(), 0,
                                                    D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE);
        context->VideoProcessorSetStreamAutoProcessingMode(processor.Get(), 0, FALSE);
        // Match desktop_nv12: full-range RGB to studio-range BT.601.
        D3D11_VIDEO_PROCESSOR_COLOR_SPACE rgb{}, yuv{};
        rgb.Nominal_Range = D3D11_VIDEO_PROCESSOR_NOMINAL_RANGE_0_255;
        yuv.Nominal_Range = D3D11_VIDEO_PROCESSOR_NOMINAL_RANGE_16_235;
        context->VideoProcessorSetStreamColorSpace(processor.Get(), 0, &rgb);
        context->VideoProcessorSetOutputColorSpace(processor.Get(), &yuv);
        return S_OK;
    }

    HRESULT convert(ID3D11Texture2D *source, ID3D11DeviceContext *ctx, ID3D11Texture2D *staging) {
        D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC desc{};
        desc.ViewDimension = D3D11_VPIV_DIMENSION_TEXTURE2D;
        ComPtr<ID3D11VideoProcessorInputView> input;
        MR_DUP_TRY(device->CreateVideoProcessorInputView(source, formats.Get(), &desc, &input));
        D3D11_VIDEO_PROCESSOR_STREAM stream{};
        stream.Enable = TRUE;
        stream.pInputSurface = input.Get();
        MR_DUP_TRY(context->VideoProcessorBlt(processor.Get(), view.Get(), frame++, 1, &stream));
        ctx->CopyResource(staging, output.Get());
        return S_OK;
    }
};

class Duplication {
    ComPtr<ID3D11Device> device;
    ComPtr<ID3D11DeviceContext> context;
    ComPtr<IDXGIOutputDuplication> desktop;
    ComPtr<ID3D11Texture2D> staging;
    Scaler scaler;
    bool mapped = false;
    LONGLONG present = 0;
    Region region{};

    HRESULT attach(const Region &r) {
        ComPtr<IDXGIFactory1> factory;
        MR_DUP_TRY(CreateDXGIFactory1(IID_PPV_ARGS(&factory)));
        for (UINT a = 0;; ++a) {
            ComPtr<IDXGIAdapter1> adapter;
            MR_DUP_TRY(factory->EnumAdapters1(a, &adapter));
            for (UINT i = 0;; ++i) {
                ComPtr<IDXGIOutput> output;
                const auto hr = adapter->EnumOutputs(i, &output);
                if (hr == DXGI_ERROR_NOT_FOUND)
                    break;
                MR_DUP_TRY(hr);
                DXGI_OUTPUT_DESC desc{};
                MR_DUP_TRY(output->GetDesc(&desc));
                if (!r.matches(desc))
                    continue;
                ComPtr<IDXGIOutput1> monitor;
                MR_DUP_TRY(output.As(&monitor));
                UINT flags = D3D11_CREATE_DEVICE_BGRA_SUPPORT;
                if (r.scaled())
                    flags |= D3D11_CREATE_DEVICE_VIDEO_SUPPORT;
                MR_DUP_TRY(D3D11CreateDevice(adapter.Get(), D3D_DRIVER_TYPE_UNKNOWN, nullptr, flags,
                                             nullptr, 0, D3D11_SDK_VERSION, &device, nullptr, &context));
                return monitor->DuplicateOutput(device.Get(), &desktop);
            }
        }
    }

    HRESULT copy(IDXGIResource *resource) {
        ComPtr<ID3D11Texture2D> source;
        MR_DUP_TRY(resource->QueryInterface(IID_PPV_ARGS(&source)));
        D3D11_TEXTURE2D_DESC desc{};
        source->GetDesc(&desc);
        if (desc.Width != UINT(region.sw) || desc.Height != UINT(region.sh) ||
            desc.Format != DXGI_FORMAT_B8G8R8A8_UNORM || desc.ArraySize != 1 ||
            desc.SampleDesc.Count != 1 || desc.MipLevels != 1)
            return DXGI_ERROR_UNSUPPORTED;
        if (region.scaled())
            return scaler.convert(source.Get(), context.Get(), staging.Get());
        context->CopyResource(staging.Get(), source.Get());
        return S_OK;
    }

  public:
    Duplication() = default;
    Duplication(const Duplication &) = delete;
    Duplication &operator=(const Duplication &) = delete;
    ~Duplication() { unmap(); }

    HRESULT open(const Region &r, unsigned fps) {
        region = r;
        MR_DUP_TRY(attach(r));
        DXGI_OUTDUPL_DESC desc{};
        desktop->GetDesc(&desc);
        if (desc.ModeDesc.Width != UINT(r.sw) || desc.ModeDesc.Height != UINT(r.sh) ||
            desc.ModeDesc.Format != DXGI_FORMAT_B8G8R8A8_UNORM ||
            desc.Rotation != DXGI_MODE_ROTATION_IDENTITY)
            return DXGI_ERROR_UNSUPPORTED;
        if (r.scaled())
            MR_DUP_TRY(scaler.init(device.Get(), context.Get(), r, fps));
        D3D11_TEXTURE2D_DESC td{};
        td.Width = r.w;
        td.Height = r.h;
        td.MipLevels = td.ArraySize = td.SampleDesc.Count = 1;
        td.Format = r.scaled() ? DXGI_FORMAT_NV12 : DXGI_FORMAT_B8G8R8A8_UNORM;
        td.Usage = D3D11_USAGE_STAGING;
        td.CPUAccessFlags = D3D11_CPU_ACCESS_READ;
        return device->CreateTexture2D(&td, nullptr, &staging);
    }

    // The desktop agent also serves input over this pipe. Never wait for an
    // unbounded desktop change. Pointer-only updates use the cursor channel.
    HRESULT acquire(Image &image, bool repeat, UINT timeout) {
        DXGI_OUTDUPL_FRAME_INFO info{};
        ComPtr<IDXGIResource> surface;
        const HRESULT hr = desktop->AcquireNextFrame(timeout, &info, &surface);
        bool updated = false;
        if (hr != DXGI_ERROR_WAIT_TIMEOUT) {
            MR_DUP_TRY(hr);
            const auto stamp = info.LastPresentTime.QuadPart;
            updated = stamp && stamp != present;
            const auto result = updated ? copy(surface.Get()) : S_OK;
            surface.Reset();
            // Release exactly once, including conversion and device failures.
            MR_DUP_TRY(desktop->ReleaseFrame());
            MR_DUP_TRY(result);
            if (updated)
                present = stamp;
        }
        if (!updated && (!repeat || !present))
            return S_FALSE;

        D3D11_MAPPED_SUBRESOURCE map{};
        MR_DUP_TRY(context->Map(staging.Get(), 0, D3D11_MAP_READ, 0, &map));
        mapped = true;
        if (!map.pData || map.RowPitch < UINT(region.w) * (region.scaled() ? 1u : 4u)) {
            unmap();
            return E_FAIL;
        }
        image = {static_cast<const BYTE *>(map.pData), map.RowPitch,
                 region.scaled() ? Backend::Nv12 : Backend::Bgra, !updated};
        return S_OK;
    }

    void unmap() {
        if (mapped) {
            context->Unmap(staging.Get(), 0);
            mapped = false;
        }
    }
};
#undef MR_DUP_TRY
} // namespace desktop_capture
