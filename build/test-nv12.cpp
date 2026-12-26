// Exercise misaligned buffers, sub-vector frame widths and arbitrary alpha.
// The optimized path must retain byte-for-byte compatibility with the original.
#include "../native/desktop_nv12.hpp"
#include <cassert>
#include <vector>
#include <cstdio>
#include <random>

int main() {
    std::mt19937 random(0x1234);
    for (int w : {2, 4, 6, 8, 10, 14, 16, 18, 64, 1920, 2560, 2880, 3840}) {
        int h = w < 64 ? 512 : 40;
        size_t count = size_t(w) * h;
        for (int pad = 0; pad < 4; ++pad) {
            std::vector<uint8_t> rgb(pad + count * 4), actual(16 + pad + count * 3 / 2, 0xce),
                expected = actual;
            for (auto &value : rgb)
                value = uint8_t(random());
            auto *source = rgb.data() + pad;
            auto *y = expected.data() + pad;
            auto *uv = y + count;
            for (int row = 0; row < h; ++row)
                for (int x = 0; x < w; ++x) {
                    auto p = source + 4 * (row * w + x);
                    int b = p[0], g = p[1], r = p[2];
                    *y++ = uint8_t(((66 * r + 129 * g + 25 * b + 128) >> 8) + 16);
                    if (!((x | row) & 1)) {
                        *uv++ = uint8_t(((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128);
                        *uv++ = uint8_t(((112 * r - 94 * g - 18 * b + 128) >> 8) + 128);
                    }
                }
            desktop_nv12::convert(source, actual.data() + pad, w, h);
            assert(actual == expected);
        }
    }
    puts("NV12: all 52 scalar reference comparisons passed");
}
