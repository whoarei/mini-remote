// Run from a Visual Studio x64 developer prompt:
// cl /std:c++20 /EHsc build\test-scaling.cpp d3d11.lib d3dcompiler.lib user32.lib
#define NOMINMAX
#include <windows.h>
#include <d3d11.h>
#include <wrl/client.h>
#include <cstdio>
#include <vector>
#include "../native/desktop_scaler.hpp"
#include "../native/view_geometry.hpp"

using Microsoft::WRL::ComPtr;
static void ok(HRESULT hr) {
    if (FAILED(hr))
        throw hr;
}

int main() {
    using desktop::anchoredPan;
    using desktop::edgeStep;
    using desktop::scaleStep;
    if (scaleStep(.95, 1) != 1000 || scaleStep(1.07, -1) != 1000 || scaleStep(4., 1) != 4000 ||
        scaleStep(.10, -1) != 100)
        return 10;
    if (edgeStep(120, 320, 20, 16) != 0 || edgeStep(0, 320, 20, 16) >= 0 ||
        edgeStep(319, 320, 20, 16) <= 0 || edgeStep(-1, 320, 20, 16) != 0)
        return 11;
    for (int anchor = 0; anchor < 400; anchor += 7) {
        double before = double(143 + anchor) / 799;
        int pan = anchoredPan(before, anchor, 1280, 400);
        if (std::abs(before * 1279 - pan - anchor) > .51)
            return 12;
    }
    if (anchoredPan(1, 0, 900, 500) != 400 || anchoredPan(0, 50, 900, 500) != 0)
        return 13;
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
        // Compare cropped and uncropped renders, including odd offsets.
        auto render = [&](UINT width, UINT height, desktop::Crop crop) {
            scaler.render(device.Get(), context.Get(), swap.Get(), width, height, crop);
            ComPtr<ID3D11Texture2D> buffer, copy;
            ok(swap->GetBuffer(0, IID_PPV_ARGS(&buffer)));
            D3D11_TEXTURE2D_DESC shape{};
            buffer->GetDesc(&shape);
            shape.Usage = D3D11_USAGE_STAGING;
            shape.BindFlags = 0;
            shape.CPUAccessFlags = D3D11_CPU_ACCESS_READ;
            ok(device->CreateTexture2D(&shape, nullptr, &copy));
            context->CopyResource(copy.Get(), buffer.Get());
            D3D11_MAPPED_SUBRESOURCE map{};
            ok(context->Map(copy.Get(), 0, D3D11_MAP_READ, 0, &map));
            std::vector<UINT> result(width * height);
            for (UINT y = 0; y < height; ++y)
                memcpy(&result[y * width], static_cast<const char *>(map.pData) + y * map.RowPitch,
                       width * 4);
            context->Unmap(copy.Get(), 0);
            return result;
        };
        for (int sharp = 0; sharp <= 3; ++sharp) {
            if (render(w, h, {w, h, 0, 0, sharp}) != data)
                return 14;
            auto native = render(111, 79, {w, h, 109, 37, sharp});
            auto all = render(640, 360, {640, 360, 0, 0, sharp});
            auto zoom = render(111, 79, {640, 360, 271, 133, sharp});
            for (int y = 1; y < 78; y++)
                for (int x = 1; x < 110; x++) {
                    if (native[y * 111 + x] != data[(y + 37) * w + x + 109])
                        return 15;
                    if (zoom[y * 111 + x] != all[(y + 133) * 640 + x + 271])
                        return 16;
                }
        }
        for (UINT y = 0; y < h; y++)
            for (UINT x = 0; x < w; x++)
                data[y * w + x] = ((x / 4) % 2) ? 0xff989898 : 0xff606060;
        context->UpdateSubresource(source, 0, nullptr, data.data(), w * 4, 0);
        int previous = -1;
        for (int sharp = 0; sharp <= 3; ++sharp) {
            auto out = render(240, 135, {240, 135, 0, 0, sharp});
            int contrast = 0;
            for (UINT x = 8; x < 232; ++x)
                contrast += std::abs(int(out[x] & 255) - 124);
            printf("CAS %d contrast=%d\n", sharp, contrast);
            if (contrast <= previous)
                return 17;
            previous = contrast;
        }
    } catch (HRESULT hr) {
        printf("D3D11 error %08lx\n", hr);
        return 5;
    }
    DestroyWindow(hwnd);
}
