// Run from a Visual Studio x64 developer prompt:
// cl /std:c++20 /EHsc build\test-scaling.cpp d3d11.lib d3dcompiler.lib user32.lib
#define NOMINMAX
#include <windows.h>
#include <d3d11.h>
#include <wrl/client.h>
#include <cstdio>
#include <vector>
#include "../native/desktop_scaler.hpp"

using Microsoft::WRL::ComPtr;
static void ok(HRESULT hr) {
    if (FAILED(hr))
        throw hr;
}

int main() {
    constexpr UINT w = 320, h = 180;
    HWND hwnd = CreateWindowW(L"STATIC", L"Scaling test", WS_POPUP, 0, 0, w, h, nullptr, nullptr, nullptr,
                              nullptr);
    if (!hwnd)
        return 2;
    try {
        DXGI_SWAP_CHAIN_DESC desc{};
        desc.BufferDesc.Width = w;
        desc.BufferDesc.Height = h;
        desc.BufferDesc.Format = DXGI_FORMAT_B8G8R8A8_UNORM;
        desc.SampleDesc.Count = 1;
        desc.BufferUsage = DXGI_USAGE_RENDER_TARGET_OUTPUT;
        desc.BufferCount = 2;
        desc.OutputWindow = hwnd;
        desc.Windowed = TRUE;
        ComPtr<ID3D11Device> device;
        ComPtr<ID3D11DeviceContext> context;
        ComPtr<IDXGISwapChain> swap;
        ok(D3D11CreateDeviceAndSwapChain(nullptr, D3D_DRIVER_TYPE_HARDWARE, nullptr,
                                         D3D11_CREATE_DEVICE_BGRA_SUPPORT, nullptr, 0, D3D11_SDK_VERSION,
                                         &desc, &swap, &device, nullptr, &context));
        desktop::Scaler scaler;
        auto source = scaler.setup(device.Get(), w, h);
        std::vector<UINT> data(w * h);
        for (UINT y = 0; y < h; ++y)
            for (UINT x = 0; x < w; ++x)
                data[y * w + x] =
                    x < w / 2 ? (x % 2 ? 0xffeeeeee : 0xff101010) : (y < h / 2 ? 0xff663311 : 0xff117755);
        context->UpdateSubresource(source, 0, nullptr, data.data(), w * 4, 0);
        for (UINT width : {320u, 400u, 273u, 160u, 80u, 320u}) {
            UINT height = width * 9 / 16;
            scaler.render(device.Get(), context.Get(), swap.Get(), width, height);
            ComPtr<ID3D11Texture2D> buffer, copy;
            ok(swap->GetBuffer(0, IID_PPV_ARGS(&buffer)));
            D3D11_TEXTURE2D_DESC shape{};
            buffer->GetDesc(&shape);
            if (shape.Width != width || shape.Height != height)
                return 3;
            shape.Usage = D3D11_USAGE_STAGING;
            shape.BindFlags = 0;
            shape.CPUAccessFlags = D3D11_CPU_ACCESS_READ;
            ok(device->CreateTexture2D(&shape, nullptr, &copy));
            context->CopyResource(copy.Get(), buffer.Get());
            D3D11_MAPPED_SUBRESOURCE map{};
            ok(context->Map(copy.Get(), 0, D3D11_MAP_READ, 0, &map));
            int wrong = 0, partial = 0;
            for (UINT y = 0; y < height; y++) {
                auto row = reinterpret_cast<const UINT *>(static_cast<const char *>(map.pData) +
                                                          y * map.RowPitch);
                for (UINT x = 0; x < width; ++x) {
                    if (width == w && row[x] != data[y * w + x])
                        wrong++;
                    if (x > width * 3 / 4 && y == height / 4 && row[x] != 0xff663311)
                        wrong++;
                    if (x > width * 3 / 4 && y == 3 * height / 4 && row[x] != 0xff117755)
                        wrong++;
                    if (x < width / 3) {
                        UINT value = row[x] & 255;
                        if (value > 20 && value < 234)
                            partial++;
                        if (width <= 160 && (value < 125 || value > 129))
                            wrong++;
                    }
                }
            }
            context->Unmap(copy.Get(), 0);
            printf("%ux%u  mismatches=%d  filtered=%d\n", width, height, wrong, partial);
            if (wrong || (width != w && !partial))
                return 4;
        }
    } catch (HRESULT hr) {
        printf("D3D11 error %08lx\n", hr);
        return 5;
    }
    DestroyWindow(hwnd);
}
