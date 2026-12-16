// Exercise the exact D3D11 texture readback path without capturing a desktop.
#include "../native/viewer.cpp"
#include <cassert>

int main() {
    desktop::Preferences prefs{800, 520, 0, 0, 2, 0, 2};
    assert(viewer_init(2, 1, 1, &prefs) == 0);
    for (int width : {640, 1920, 3840}) {
        int height = width == 640 ? 480 : 1080;
        assert(viewer_size(width, height, 30, width == 3840 ? 0 : 1, 2, false) == 0);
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
    }
    viewer_stop(&prefs);
    puts("CLI readback passed: 640x480, 1920x1080, 3840x1080");
}
