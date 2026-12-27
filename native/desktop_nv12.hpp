#pragma once
#include <cstdint>
#include <cstddef>
#if defined(_M_X64)
#include <intrin.h>
#include <tmmintrin.h>
#endif

namespace desktop_nv12 {
// BGRA desktop to limited-range NV12. Preserve the original BT.601 integer
// rounding and use the top-left pixel of each 2x2 block for chroma.
#if defined(_M_X64)
inline bool hasSSSE3() {
    int cpu[4]{};
    __cpuid(cpu, 1);
    return (cpu[2] & (1 << 9)) != 0;
}
inline __m128i yTerms(__m128i pixels) {
    // Split 129*G so each pair fits in a signed word, even for white.
    const auto bgrg =
        _mm_shuffle_epi8(pixels, _mm_setr_epi8(0, 1, 2, 1, 4, 5, 6, 5, 8, 9, 10, 9, 12, 13, 14, 13));
    return _mm_maddubs_epi16(bgrg, _mm_set1_epi32(25 | (68 << 8) | (66 << 16) | (61 << 24)));
}
inline __m128i uvTerms(__m128i pixels) {
    const auto even = _mm_shuffle_epi32(pixels, _MM_SHUFFLE(2, 2, 0, 0));
    return _mm_maddubs_epi16(
        even, _mm_setr_epi8(112, -74, -38, 0, -18, -94, 112, 0, 112, -74, -38, 0, -18, -94, 112, 0));
}
inline __m128i bytes(__m128i left, __m128i right, int offset) {
    const auto sums = _mm_hadd_epi16(left, right);
    // Final biased values are in [0,65535]. Use modular word addition and
    // an unsigned shift to match the scalar result for negative chroma too.
    const auto rounded = _mm_add_epi16(sums, _mm_set1_epi16(short(offset * 256 + 128)));
    const auto channels = _mm_srli_epi16(rounded, 8);
    return _mm_packus_epi16(channels, channels);
}
#endif
inline void convert(const uint8_t *src, uint8_t *dst, int width, int height, size_t pitch) {
    auto *uv = dst + size_t(width) * height;
#if defined(_M_X64)
    static const bool fast = hasSSSE3();
    const int limit = fast ? (width & ~7) : 0;
#endif
    for (int y = 0; y < height; ++y) {
        int x = 0;
#if defined(_M_X64)
        for (; x < limit; x += 8) {
            auto left = _mm_loadu_si128(reinterpret_cast<const __m128i *>(src + 4 * x));
            auto right = _mm_loadu_si128(reinterpret_cast<const __m128i *>(src + 4 * x + 16));
            _mm_storel_epi64(reinterpret_cast<__m128i *>(dst + x),
                             bytes(yTerms(left), yTerms(right), 16));
            if ((y & 1) == 0)
                _mm_storel_epi64(reinterpret_cast<__m128i *>(uv + x),
                                 bytes(uvTerms(left), uvTerms(right), 128));
        }
#endif
        for (; x < width; ++x) {
            int b = src[x * 4], g = src[x * 4 + 1], r = src[x * 4 + 2];
            dst[x] = uint8_t(((66 * r + 129 * g + 25 * b + 128) >> 8) + 16);
            if (((x | y) & 1) == 0) {
                uv[x] = uint8_t(((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128);
                uv[x + 1] = uint8_t(((112 * r - 94 * g - 18 * b + 128) >> 8) + 128);
            }
        }
        src += pitch;
        dst += width;
        if ((y & 1) == 0)
            uv += width;
    }
}
inline void convert(const uint8_t *src, uint8_t *dst, int width, int height) {
    convert(src, dst, width, height, size_t(width) * 4);
}
} // namespace desktop_nv12
