// Run on any Linux builder. Never write to a live DRM connector.
#include "../native/rk_headless.hpp"
#include <cassert>
#include <cstdlib>

int main() {
    using namespace rk_headless;
    using namespace std::string_literals;
    assert(supported("board,custom\0rockchip,rk3588\0"s));
    assert(!supported("rockchip,rk3588s\0"s));
    assert(!supported("rockchip,rk3568\0"s));
    assert(!supported("rockchip,rk3588"));
    assert(!supported(""));

    char tmp[] = "/tmp/mini-display-XXXXXX";
    assert(mkdtemp(tmp));
    const fs::path drm(tmp);
    const auto first = drm / "card0-HDMI-A-1";
    const auto second = drm / "card0-HDMI-A-2";
    const auto other = drm / "card0-DP-1";
    const auto output = [](const fs::path &path, const char *state, const char *enabled) {
        fs::create_directory(path);
        std::ofstream(path / "status") << state << '\n';
        std::ofstream(path / "enabled") << enabled << '\n';
        std::ofstream(path / "edid", std::ios::binary);
    };
    fs::create_directory(drm / "card0");
    output(drm / "card0-Writeback-1", "unknown", "disabled");
    output(second, "disconnected", "disabled");
    assert(!disconnected(drm));
    output(first, "disconnected", "disabled");
    assert(disconnected(drm));
    output(first, "disconnected", "enabled");
    assert(disconnected(drm)); // Xorg retained the virtual CRTC between sessions.
    std::ofstream(first / "edid", std::ios::binary).put('\0');
    assert(!disconnected(drm));
    output(first, "connected", "disabled");
    assert(!disconnected(drm));
    output(first, "disconnected", "enabled");
    output(second, "connected", "disabled");
    assert(!disconnected(drm)); // Do not take over a plugged-in but disabled screen.
    output(second, "disconnected", "enabled");
    assert(!disconnected(drm));
    output(second, "disconnected", "disabled");
    output(other, "unknown", "disabled");
    assert(!disconnected(drm));
    output(other, "disconnected", "disabled");
    assert(disconnected(drm));
    output(first, "connected", "enabled");
    assert(!disconnected(drm));
    assert(disconnected(drm, true)); // This is the expected status under our override.
    int probe = open((first / "status").c_str(), O_RDONLY);
    int owner = open((first / "status").c_str(), O_RDONLY);
    assert(!retainable(drm, probe));
    assert(flock(owner, LOCK_EX | LOCK_NB) == 0);
    assert(retainable(drm, probe));
    output(first, "connected", "disabled");
    assert(!retainable(drm, probe));
    output(first, "connected", "enabled");
    std::ofstream(first / "edid", std::ios::binary).put('x');
    assert(!retainable(drm, probe));
    output(first, "connected", "enabled");
    close(owner);
    assert(!retainable(drm, probe));
    close(probe);
    output(first, "unknown", "enabled");
    assert(!disconnected(drm, true));
    output(first, "connected", "unknown");
    assert(!disconnected(drm, true));
    output(first, "disconnected", "enabled");
    assert(!disconnected(drm, true));
    output(first, "connected", "enabled");
    std::ofstream(first / "edid", std::ios::binary).put('\0');
    assert(!disconnected(drm, true));
    output(first, "connected", "enabled");
    output(other, "connected", "enabled");
    assert(!disconnected(drm, true));
    output(first, "disconnected", "disabled");
    output(other, "disconnected", "disabled");
    fs::remove(second / "status");
    assert(!disconnected(drm));
    fs::remove_all(drm);
}
