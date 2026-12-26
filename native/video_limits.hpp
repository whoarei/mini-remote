#pragma once
#include <cstddef>
#include <cstdint>

namespace video_limits {
constexpr size_t MaxFrame = 8 * 1024 * 1024;
constexpr unsigned ReorderPackets = 4096;
constexpr unsigned RetransmitPackets = 8192;

// A missing reference invalidates all following inter frames. Ask for a new
// random-access picture and never forward a broken prediction chain.
struct Recovery {
    enum Result { Send, Refresh, Failed };
    unsigned attempts = 0;
    Result check(const uint8_t *bytes, size_t size, bool hevc, size_t capacity = MaxFrame) {
        if (size && size <= capacity) {
            if (!attempts)
                return Send;
            for (size_t i = 3; i < size; ++i) {
                if (bytes[i - 3] || bytes[i - 2] || bytes[i - 1] != 1)
                    continue;
                unsigned type = hevc ? (bytes[i] >> 1) & 63 : bytes[i] & 31;
                if (hevc ? (type >= 16 && type <= 21) : type == 5) {
                    attempts = 0;
                    return Send;
                }
            }
        }
        return ++attempts <= 3 ? Refresh : Failed;
    }
};
} // namespace video_limits
