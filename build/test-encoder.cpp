// Encode only generated pixels. No desktop read or input injection.
#include "../native/windows_host.cpp"
#include <vector>
#include <future>
#include <io.h>
#include <fcntl.h>
int encodeTest(int width) {
    int height = width == 640 ? 480 : 1080;
    int rect[] = {0, 0, width, height, width, height};
    if (!win_video_start(rect, 30, 16))
        return 1;
    std::vector<BYTE> out(4194304);
    int count = 0;
    bool refreshed = false;
    for (int i = 0; i < 45; i++) {
        if (i == 12 || i == 24) {
            win_video_adjust(i == 12 ? 50 : 100, i == 12);
            ComPtr<ICodecAPI> api;
            VARIANT target{};
            if (FAILED(video->codec.As(&api)) ||
                FAILED(api->GetValue(&CODECAPI_AVEncCommonMeanBitRate, &target)) ||
                target.ulVal != (i == 12 ? 8000000u : 16000000u))
                return 5;
        }
        std::fill_n(reinterpret_cast<unsigned *>(video->pixels), width * height, 0x004589bf + i);
        int len = 0;
        if (!video->encode(out.data(), int(out.size()), len))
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
    fprintf(stderr, "%dx%d: %d frames\n", width, height, count);
    win_video_stop();
    if (!refreshed)
        return 6;
    if (count < 30)
        return 4;
    return 0;
}

int main() {
    _setmode(_fileno(stdout), _O_BINARY);
    if (int rc = encodeTest(640))
        return rc;
    auto other = std::async(std::launch::async, encodeTest, 1920);
    int rc = encodeTest(3840);
    return rc ? rc : other.get();
}
