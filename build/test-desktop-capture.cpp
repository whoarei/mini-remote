// Headless tests. No monitor duplication, desktop input or user pixels.
#define WIN32_LEAN_AND_MEAN
#define NOMINMAX
#include "../native/desktop_capture.hpp"
#include <array>
#include <cassert>
#include <cstdio>
#include <vector>

using namespace desktop_capture;

struct FakeSource {
    static inline int opens = 0, closes = 0;
    static inline HRESULT setup = S_OK, read = S_OK;
    static inline bool have = false;
    static inline UINT wait = 0;
    ~FakeSource() { ++closes; }
    HRESULT open(const Region &r, unsigned fps) {
        ++opens;
        assert(r.sw == 2880 && r.h == 1800 && fps == 60);
        have = false;
        return setup;
    }
    HRESULT acquire(Image &out, bool repeat, UINT timeout) {
        assert(timeout <= 12);
        wait = timeout;
        if (FAILED(read))
            return read;
        if (read == S_FALSE && (!repeat || !have))
            return S_FALSE;
        have = true;
        out.backend = Backend::Bgra;
        out.repeat = read == S_FALSE;
        return S_OK;
    }
};

static void lifecycle() {
    const int rect[]{-2880, 0, 2880, 1800, 2880, 1800};
    Image frame;
    Stream<FakeSource> dual;
    dual.start(rect, 60, false);
    assert(dual.poll(frame, 0, true) == Result::UseGdi && !FakeSource::opens);
    Stream<FakeSource> capture;
    capture.start(rect, 60, true);
    FakeSource::read = S_FALSE;
    assert(capture.poll(frame, 1, true) == Result::Idle && FakeSource::wait == 12);
    // Do not submit an uninitialised texture on a pointer-only update.
    assert(capture.poll(frame, 100, true) == Result::Idle);
    FakeSource::read = S_OK;
    assert(capture.poll(frame, 106, false) == Result::Frame && !frame.repeat);
    FakeSource::read = S_FALSE;
    assert(capture.poll(frame, 123, false) == Result::Idle && FakeSource::wait <= 2);
    assert(capture.poll(frame, 140, true) == Result::Frame && frame.repeat); // IDR
    assert(capture.poll(frame, 289, false) == Result::Idle && !FakeSource::wait);
    assert(capture.poll(frame, 290, false) == Result::Frame && frame.repeat); // Keepalive
    FakeSource::read = DXGI_ERROR_ACCESS_LOST;
    assert(capture.poll(frame, 291, true) == Result::UseGdi && FakeSource::closes == 1);
    assert(capture.error == DXGI_ERROR_ACCESS_LOST);
    FakeSource::read = S_FALSE;
    assert(capture.poll(frame, 3290, true) == Result::UseGdi && FakeSource::opens == 1);
    assert(capture.poll(frame, 3291, true) == Result::Idle && FakeSource::opens == 2);
    assert(capture.poll(frame, 3441, true) == Result::UseGdi && FakeSource::closes == 2);
    assert(capture.error == DXGI_ERROR_WAIT_TIMEOUT);
    FakeSource::read = S_OK;
    assert(capture.poll(frame, 6442, true) == Result::Frame && !frame.repeat);
    assert(capture.error == S_OK);
    capture.disable();
    assert(capture.poll(frame, 6443, true) == Result::UseGdi && FakeSource::closes == 3);
    // A permanently unsupported output must never thrash the graphics driver.
    FakeSource::setup = DXGI_ERROR_UNSUPPORTED;
    Stream<FakeSource> unsupported;
    unsupported.start(rect, 60, true);
    assert(unsupported.poll(frame, 0, true) == Result::UseGdi);
    assert(unsupported.poll(frame, 99999, true) == Result::UseGdi);
    assert(FakeSource::opens == 4 && FakeSource::closes == 4);
}

static void geometry() {
    Region r{-2880, -400, 2880, 1800, 1728, 1080};
    DXGI_OUTPUT_DESC d{};
    d.DesktopCoordinates = {-2880, -400, 0, 1400};
    d.Rotation = DXGI_MODE_ROTATION_IDENTITY;
    assert(!r.matches(d));
    d.AttachedToDesktop = TRUE;
    assert(r.matches(d) && r.scaled());
    d.Rotation = DXGI_MODE_ROTATION_ROTATE90;
    assert(!r.matches(d));
    d.Rotation = DXGI_MODE_ROTATION_IDENTITY;
    ++d.DesktopCoordinates.right;
    assert(!r.matches(d));
    d.DesktopCoordinates = {0, 0, 2880, 1800};
    assert(!r.matches(d));
}

static void rows() {
    // Widths that need alignment on common drivers, and different contents
    // across every Y and UV row to catch a plane offset or padding error.
    for (const unsigned w : {64u, 66u, 1728u, 2880u, 3840u}) {
        constexpr unsigned h = 12;
        const unsigned pitch = (w + 255) & ~255u;
        std::vector<BYTE> mapped(pitch * h * 3 / 2, 0xab), expected(w * h * 3 / 2, 0);
        for (unsigned y = 0; y < h * 3 / 2; ++y)
            for (unsigned x = 0; x < w; ++x)
                mapped[y * pitch + x] = expected[y * w + x] = BYTE(x * 47 + y * 13);
        std::vector<BYTE> out(expected.size() + 2, 0xcd);
        Image{mapped.data(), pitch, Backend::Nv12}.toNv12(out.data() + 1, w, h);
        assert(out.front() == 0xcd && out.back() == 0xcd);
        assert(std::equal(expected.begin(), expected.end(), out.begin() + 1));
    }
}

static void timings() {
    Timing t;
    Image fresh{nullptr, 0, Backend::Bgra};
    t.record(fresh, 102, 202);
    ++t.idle;
    fresh.repeat = true;
    t.record(fresh, 101, 200);
    std::array<unsigned, 8> actual{};
    t.take(actual.data(), S_OK);
    assert((actual == std::array<unsigned, 8>{2, 102, 201, 1, 1, 1, 1, 0}));
    t.record({}, 190, 400);
    t.take(actual.data(), DXGI_ERROR_ACCESS_LOST);
    assert(
        (actual == std::array<unsigned, 8>{1, 190, 400, 0, 0, 0, 0, unsigned(DXGI_ERROR_ACCESS_LOST)}));
    t.take(actual.data(), S_OK);
    assert((actual == std::array<unsigned, 8>{}));
}

int main() {
    lifecycle();
    geometry();
    rows();
    timings();
    puts("Capture: output matching, idle/IDR, lost device, GDI fallback, padded NV12 and timing passed");
}
