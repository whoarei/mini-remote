#pragma once
#include <algorithm>
#include <cmath>
#include <cstdint>

namespace desktop {
struct Preferences {
    int32_t width, height, maximized, zoomPermille, sharpness, pinned, quality, volume;
    // Physical desktop coordinates. Older settings only have the size in DIPs.
    int32_t x = INT32_MIN, y = INT32_MIN;
    int32_t nativeVideo = 1, frameRate = 60;
    int32_t mouseDelay = 300;
    int32_t zoomShortcuts = 1;
};
static_assert(sizeof(Preferences) == 56);

// All samples use local DIPs. No timer can activate the cursor while it is
// parked. A genuine move at/after the threshold is the first packet sent.
struct MouseGate {
    bool active = false, sampling = false;
    int startX = 0, startY = 0, lastX = 0, lastY = 0;
    uint64_t start = 0, last = 0;
    unsigned buttons = 0;
    bool claiming = false, waitMotion = false;

    void leave() {
        if (!buttons)
            *this = {};
    }
    bool move(int x, int y, uint64_t now, int delay) {
        // Repainting the dock can synthesize WM_MOUSEMOVE at the click
        // position. A claim must never generate movement on its own.
        if (waitMotion && x == lastX && y == lastY)
            return false;
        waitMotion = false;
        if (active || buttons || !delay) {
            active = true;
            return true;
        }
        if (delay < 0)
            return false;
        if (sampling && x == lastX && y == lastY)
            return false;
        if (!sampling || now - last > 120) {
            startX = x;
            startY = y;
            start = now;
            sampling = true;
        }
        lastX = x;
        lastY = y;
        last = now;
        const auto dx = int64_t(x) - startX, dy = int64_t(y) - startY;
        active = now - start >= uint64_t(delay) && dx * dx + dy * dy >= 144;
        return active;
    }
};

inline int scaleStep(double current, int steps) {
    double factor = std::pow(1.125, std::clamp(steps, -16, 16));
    int next = int(std::round(current * factor * 1000));
    // Land on native pixels before crossing from shrink to enlarge or back.
    if ((current < 1 && next > 1000) || (current > 1 && next < 1000))
        return 1000;
    return std::clamp(next, 100, 4000);
}
inline int anchoredPan(double fraction, int pixel, int size, int page) {
    const int target = int(std::round(fraction * std::max(1, size - 1))) - pixel;
    return std::clamp(target, 0, std::max(0, size - page));
}
inline int edgeStep(int pixel, int page, int edge, int elapsedMs) {
    if (pixel < 0 || pixel >= page)
        return 0;
    int dist = std::min(pixel, page - 1 - pixel);
    if (dist >= edge)
        return 0;
    double t = double(edge - dist) / edge;
    int speed = std::max(1, int(std::round(t * t * std::clamp(elapsedMs, 1, 45) * 1.05)));
    return pixel < page / 2 ? -speed : speed;
}
} // namespace desktop
