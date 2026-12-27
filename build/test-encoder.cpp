// Encode only generated pixels. No desktop read or input injection.
#include "../native/windows_host.cpp"
#include <vector>
#include <future>
#include <io.h>
#include <fcntl.h>
static bool testCaptureQoS() {
    auto state = [] {
        THREAD_POWER_THROTTLING_STATE s{THREAD_POWER_THROTTLING_CURRENT_VERSION, 0, 0};
        GetThreadInformation(GetCurrentThread(), ThreadPowerThrottling, &s, sizeof(s));
        return s;
    };
    const auto before = state();
    {
        CaptureQoS first;
        first.start();
        if (!first.active)
            return !CaptureQoS::users;
        if (before.ControlMask || CaptureQoS::users != 1 || !state().ControlMask)
            return false;
        {
            CaptureQoS second;
            second.start();
            if (!second.active || CaptureQoS::users != 2)
                return false;
        }
        if (CaptureQoS::users != 1 || !state().ControlMask)
            return false;
    }
    return !CaptureQoS::users && state().ControlMask == before.ControlMask;
}

int encodeTest(int width, int height, unsigned fps, unsigned mbps) {
    int rect[] = {0, 0, width, height, width, height};
    if (!win_video_start(rect, fps, mbps, true))
        return 1;
    std::vector<unsigned> pixels(size_t(width) * height);
    desktop_capture::Image image{reinterpret_cast<const BYTE *>(pixels.data()), UINT(width * 4)};
    std::vector<BYTE> out(video_limits::MaxFrame);
    int count = 0;
    bool refreshed = false;
    for (int i = 0; i < 45; i++) {
        if (i == 12 || i == 24) {
            win_video_adjust(i == 12 ? 50 : 100, i == 12);
            ComPtr<ICodecAPI> api;
            VARIANT target{};
            if (FAILED(video->codec.As(&api)) ||
                FAILED(api->GetValue(&CODECAPI_AVEncCommonMeanBitRate, &target)) ||
                target.ulVal != mbps * (i == 12 ? 500000u : 1000000u))
                return 5;
        }
        std::fill(pixels.begin(), pixels.end(), 0x004589bf + i);
        int len = 0;
        if (!video->encode(image, out.data(), int(out.size()), len))
            return 2;
        if (len) {
            if (i >= 12 && i < 20)
                for (int j = 3; j < len; ++j)
                    if (out[j - 3] == 0 && out[j - 2] == 0 && out[j - 1] == 1 && (out[j] & 31) == 5)
                        refreshed = true;
            if (!count && (len < 5 || out[0] || out[1] || (out[2] != 1 && out[3] != 1)))
                return 3;
            if (width == 640)
                fwrite(out.data(), 1, len, stdout);
            ++count;
        }
    }
    fprintf(stderr, "%dx%d @%u, %u Mbps: %d frames\n", width, height, fps, mbps, count);
    win_video_stop();
    if (!refreshed)
        return 6;
    if (count < 30)
        return 4;
    return 0;
}

int main() {
    _setmode(_fileno(stdout), _O_BINARY);
    if (!testCaptureQoS())
        return 7;
    if (int rc = encodeTest(640, 480, 30, 16))
        return rc;
    auto other = std::async(std::launch::async, encodeTest, 1920, 1080, 60u, 16u);
    if (int rc = encodeTest(3840, 1080, 30, 16))
        return rc;
    if (int rc = other.get())
        return rc;
    if (int rc = encodeTest(3840, 2160, 30, 60))
        return rc;
    return encodeTest(3840, 2160, 60, 60);
}
