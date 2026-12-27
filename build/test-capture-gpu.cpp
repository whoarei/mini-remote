// Generated pixels only. No output duplication or desktop access. Check the
// hardware video processor against our existing limited-range BT.601 path.
#define NOMINMAX
#define WIN32_LEAN_AND_MEAN
#include "../native/desktop_duplication.hpp"
#include <cassert>
#include <cmath>
#include <cstdio>
#include <vector>

using namespace desktop_capture;

static bool verify(ID3D11Device *device, ID3D11DeviceContext *context, Region r) {
    Scaler scaler;
    HRESULT hr = scaler.init(device, context, r, 60);
    if (FAILED(hr)) {
        printf("Hardware scaling unavailable (%08lX), use GDI for this output\n", hr);
        return false;
    }

    D3D11_TEXTURE2D_DESC td{};
    td.Width = r.sw;
    td.Height = r.sh;
    td.Format = DXGI_FORMAT_B8G8R8A8_UNORM;
    td.SampleDesc.Count = td.MipLevels = td.ArraySize = 1;
    ComPtr<ID3D11Texture2D> input, readback;
    assert(SUCCEEDED(device->CreateTexture2D(&td, nullptr, &input)));
    td.Usage = D3D11_USAGE_STAGING;
    td.CPUAccessFlags = D3D11_CPU_ACCESS_READ;
    td.Format = DXGI_FORMAT_NV12;
    td.Width = r.w;
    td.Height = r.h;
    assert(SUCCEEDED(device->CreateTexture2D(&td, nullptr, &readback)));

    constexpr uint32_t colors[]{0x000000, 0xffffff, 0xff0000, 0x00ff00,
                                0x0000ff, 0xffff00, 0x00ffff, 0xff00ff};
    std::vector<uint32_t> pixels(size_t(r.sw) * r.sh);
    std::vector<BYTE> nv12(size_t(r.w) * r.h * 3 / 2);
    int worst = 0;
    for (int flip : {0, 7}) {
        for (int y = 0; y < r.sh; ++y)
            for (int x = 0; x < r.sw; ++x)
                pixels[y * r.sw + x] = colors[(x * 4 / r.sw + 4 * (y * 2 / r.sh)) ^ flip] | 0xff000000u;
        context->UpdateSubresource(input.Get(), 0, nullptr, pixels.data(), r.sw * 4, 0);
        hr = scaler.convert(input.Get(), context, readback.Get());
        if (FAILED(hr)) {
            printf("Hardware conversion unsupported (%08lX), use GDI for this output\n", hr);
            return false;
        }
        D3D11_MAPPED_SUBRESOURCE map{};
        assert(SUCCEEDED(context->Map(readback.Get(), 0, D3D11_MAP_READ, 0, &map)));
        assert(map.RowPitch >= UINT(r.w));
        Image{static_cast<const BYTE *>(map.pData), map.RowPitch, Backend::Nv12}.toNv12(nv12.data(), r.w,
                                                                                        r.h);
        context->Unmap(readback.Get(), 0);
        for (int index = 0; index < 8; ++index) {
            const int x = (r.w * (2 * (index % 4) + 1) / 8) & ~1;
            const int y = (r.h * (2 * (index / 4) + 1) / 4) & ~1;
            const auto c = colors[index ^ flip];
            const uint32_t square[]{c, c, c, c};
            BYTE reference[6]{};
            desktop_nv12::convert(reinterpret_cast<const BYTE *>(square), reference, 2, 2);
            const int uv = r.w * r.h + (y / 2) * r.w + x;
            worst = std::max({worst, std::abs(nv12[y * r.w + x] - reference[0]),
                              std::abs(nv12[uv] - reference[4]), std::abs(nv12[uv + 1] - reference[5])});
        }
    }
    printf("GPU %dx%d -> %dx%d: maximum flat color difference %d\n", r.sw, r.sh, r.w, r.h, worst);
    assert(worst <= 3);
    return true;
}

int main() {
    ComPtr<ID3D11Device> device;
    ComPtr<ID3D11DeviceContext> context;
    const auto hr =
        D3D11CreateDevice(nullptr, D3D_DRIVER_TYPE_HARDWARE, nullptr,
                          D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT, nullptr,
                          0, D3D11_SDK_VERSION, &device, nullptr, &context);
    if (FAILED(hr)) {
        printf("No hardware video device (%08lX), skipping GPU color check\n", hr);
        return 0;
    }
    verify(device.Get(), context.Get(), {0, 0, 2880, 1800, 1728, 1080});
    verify(device.Get(), context.Get(), {0, 0, 3840, 2160, 1920, 1080});
    verify(device.Get(), context.Get(), {0, 0, 1920, 1080, 1366, 768});
}
