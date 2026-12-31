#pragma once

#include <cerrno>
#include <chrono>
#include <csignal>
#include <cstdio>
#include <fcntl.h>
#include <filesystem>
#include <fstream>
#include <string>
#include <sys/file.h>
#include <thread>
#include <unistd.h>

// Only the capture worker can touch DRM sysfs. Never accept a connector,
// path or mode from a socket. RK3588's HDMI driver supplies its own modes.
namespace rk_headless {
namespace fs = std::filesystem;
using namespace std::chrono_literals;
inline constexpr unsigned request = 4;
inline constexpr unsigned retain = 8;
inline constexpr char runtime[] = "/run/mini-remote";
inline constexpr char status[] = "/sys/class/drm/card0-HDMI-A-1/status";
inline constexpr char enabled[] = "/sys/class/drm/card0-HDMI-A-1/enabled";
inline constexpr char force_path[] = "/sys/kernel/debug/dri/0/HDMI-A-1/force";

inline std::string read(const fs::path &path) {
    std::ifstream file(path);
    std::string line;
    std::getline(file, line);
    return line;
}

inline bool supported(const std::string &compatible) {
    // Device tree compatible is a list of NUL-terminated identifiers.
    for (size_t i = 0, end; (end = compatible.find('\0', i)) != std::string::npos; i = end + 1)
        if (compatible.substr(i, end - i) == "rockchip,rk3588")
            return true;
    return false;
}

inline bool disconnected(const fs::path &drm, bool holding = false) {
    bool found = false;
    std::error_code ec;
    for (const auto &entry : fs::directory_iterator(drm, ec)) {
        auto name = entry.path().filename().string();
        if (!name.starts_with("card0-") || name.starts_with("card0-Writeback-"))
            continue;
        if (name == "card0-HDMI-A-1") {
            found = true;
            // Xorg may retain an enabled CRTC after "detect". DDE still
            // requires the connector to be present when shrinking a desktop.
            // Never take over a real, disabled or newly plugged-in monitor.
            std::ifstream edid(entry.path() / "edid", std::ios::binary);
            if (!edid || edid.peek() != EOF || edid.bad())
                return false;
            const auto enabled = read(entry.path() / "enabled");
            if (read(entry.path() / "status") != (holding ? "connected" : "disconnected") ||
                (enabled != "disabled" && enabled != "enabled"))
                return false;
            continue;
        }
        if (read(entry.path() / "status") != "disconnected" ||
            read(entry.path() / "enabled") != "disabled")
            return false;
    }
    return found && !ec;
}

// A shared lock lives exactly as long as an encoder process. The directory
// is created by systemd, including in ProtectSystem=strict mount namespaces.
// No PID files, stale counters or writable runtime directory are needed.
struct Stream {
    int fd = open(runtime, O_RDONLY | O_DIRECTORY | O_CLOEXEC);
    Stream() {
        // Never block a real display on a conflicting advisory lock.
        if (fd >= 0 && flock(fd, LOCK_SH | LOCK_NB) != 0) {
            std::this_thread::sleep_for(1ms);
            flock(fd, LOCK_SH | LOCK_NB);
        }
    }
    ~Stream() {
        if (fd >= 0)
            close(fd);
    }
};

// A keep request may prolong only an existing active virtual scanout. It
// never forces a connector itself. Dropping the CRTC, plugging in a panel
// or losing the original DRM holder invalidates the request.
inline bool retainable(const fs::path &drm, int holder) {
    if (holder < 0 || flock(holder, LOCK_SH | LOCK_NB) == 0) {
        if (holder >= 0)
            flock(holder, LOCK_UN);
        return false;
    }
    return errno == EWOULDBLOCK && read(drm / "card0-HDMI-A-1/enabled") == "enabled" &&
           disconnected(drm, true);
}

inline volatile std::sig_atomic_t stopping = 0;
inline void stop(int) { stopping = 1; }

struct Output {
    int fd = -1;
    bool forced = false;
    ~Output() {
        if (forced) {
            // Only restore our own override. Do not turn off an attached screen.
            const auto force = read(force_path);
            if (!force.empty() && force != "on")
                std::fprintf(stderr, "mini-capture: HDMI-1 override changed\n");
            else if (pwrite(fd, "detect\n", 7, 0) != 7)
                std::perror("mini-capture: HDMI detect");
            else
                std::fprintf(stderr, "mini-capture: headless HDMI-1 released\n");
        }
        if (fd >= 0)
            close(fd);
    }

    bool enable() {
        if (!supported(read("/sys/firmware/devicetree/base/compatible")))
            return false;
        fd = open(status, O_RDWR | O_CLOEXEC);
        if (fd < 0)
            return false;
        if (flock(fd, LOCK_EX | LOCK_NB) != 0) {
            // Another authenticated controller already owns the override.
            // Its worker remains the only one allowed to release it.
            return errno == EWOULDBLOCK && read(force_path) == "on" &&
                   disconnected("/sys/class/drm", true);
        }
        const auto force = read(force_path);
        if ((!force.empty() && force != "unspecified") || !disconnected("/sys/class/drm"))
            return false;
        std::signal(SIGTERM, stop);
        std::signal(SIGINT, stop);
        forced = pwrite(fd, "on\n", 3, 0) == 3;
        if (!forced || read(status) != "connected")
            return false;
        std::fprintf(stderr, "mini-capture: headless HDMI-1 enabled\n");
        return true;
    }

    void hold(int directory) const {
        // Allow the initial handshake, then short gaps for encoder changes
        // and LightDM -> desktop handoff. Never hold the lock while sleeping.
        using std::chrono::steady_clock;
        auto until = steady_clock::now() + 10s;
        auto check = steady_clock::now() + 1s;
        while (forced && !stopping && steady_clock::now() < until) {
            if (steady_clock::now() >= check) {
                if (!disconnected("/sys/class/drm", true))
                    break;
                check = steady_clock::now() + 1s;
            }
            if (flock(directory, LOCK_EX | LOCK_NB) == 0) {
                flock(directory, LOCK_UN);
            } else if (errno == EWOULDBLOCK) {
                until = steady_clock::now() + 3s;
            } else {
                break;
            }
            std::this_thread::sleep_for(250ms);
        }
    }
};
} // namespace rk_headless
