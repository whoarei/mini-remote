// Exercise the exact D3D11 texture readback path without capturing a desktop.
#include "../native/viewer.cpp"
#include <cassert>

static void checkProbe(const std::vector<unsigned char> &rgb, int width, int height) {
    unsigned char sample[64 * 36 * 3]{};
    assert(viewer_probe(nullptr, sizeof(sample), width, height) < 0);
    assert(viewer_probe(sample, sizeof(sample) - 1, width, height) < 0);
    assert(viewer_probe(sample, sizeof(sample), width, height + 1) < 0);
    assert(viewer_probe(sample, sizeof(sample), width, height) == 0);
    for (int y = 0; y < 36; ++y) {
        for (int x = 0; x < 64; ++x) {
            const int offset = ((y * height / 36) * width + x * width / 64) * 3;
            for (int c = 0; c < 3; ++c)
                assert(sample[(y * 64 + x) * 3 + c] == rgb[offset + c] / 16);
        }
    }
}

int main() {
    desktop::Preferences prefs{800, 520, 0, 0, 2, 0, 2};
    assert(viewer_init(2, 1, 1, &prefs) == 0);
    struct Sample { int width, height, fps, screen; };
    for (Sample c : {Sample{640,480,30,1}, Sample{1366,768,60,1}, Sample{1920,1080,60,1},
                     Sample{3840,1080,30,0}, Sample{3840,2160,60,1}}) {
        int width=c.width, height=c.height;
        assert(viewer_size(width, height, c.fps, c.screen, 2, false) == 0);
        ComPtr<ID3D11Resource> resource;
        dec->target->GetResource(&resource);
        ComPtr<ID3D11RenderTargetView> render;
        check(dec->device->CreateRenderTargetView(resource.Get(), nullptr, &render));
        const float color[] = {1.f, 0.f, 0.5f, 1.f};
        dec->context->ClearRenderTargetView(render.Get(), color);
        std::vector<unsigned char> rgb(width * height * 3);
        assert(viewer_rgb(rgb.data(), width - 1, height) < 0);
        assert(viewer_rgb(rgb.data(), width, height) == 0);
        for (size_t offset = 0; offset < rgb.size(); offset += 3) {
            // Half intensity falls exactly between two UNORM8 values.
            assert(rgb[offset] == 255 && rgb[offset + 1] == 0);
            assert(rgb[offset + 2] == 127 || rgb[offset + 2] == 128);
        }
        checkProbe(rgb, width, height);
        auto stage = dec->probeRows;
        std::vector<unsigned char> bgra(width * height * 4);
        for (int y = 0; y < height; ++y) {
            for (int x = 0; x < width; ++x) {
                auto p = &bgra[(y * width + x) * 4];
                p[0] = BYTE(13 * x + 9 * y);
                p[1] = BYTE(5 * y + 24);
                p[2] = BYTE(29 * x + 7);
                p[3] = 255;
            }
        }
        // Update only mip zero. Compare the second probe with a fresh full
        // readback, including non-integral sample strides and padded row pitch.
        dec->context->UpdateSubresource(resource.Get(), 0, nullptr, bgra.data(), width * 4, 0);
        assert(viewer_rgb(rgb.data(), width, height) == 0);
        assert(rgb[0] == 7 && rgb[1] == 24 && rgb[2] == 0);
        checkProbe(rgb, width, height);
        assert(stage && stage.Get() == dec->probeRows.Get());
    }
    viewer_stop(&prefs);
    puts("CLI readback and probes passed: 640x480, 1366x768, 1920x1080, 3840x1080, 3840x2160");
}
