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
};
static_assert(sizeof(Preferences) == 48);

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
