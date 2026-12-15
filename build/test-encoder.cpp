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
    for (int i = 0; i < 45; i++) {
        std::fill_n(reinterpret_cast<unsigned *>(video->pixels), width * height, 0x004589bf + i);
        int len = 0;
        if (!video->encode(out.data(), int(out.size()), len))
            return 2;
        if (len) {
            if (!count && (len < 5 || out[0] || out[1] || (out[2] != 1 && out[3] != 1)))
                return 3;
            if (width == 640)
                fwrite(out.data(), 1, len, stdout);
            ++count;
        }
    }
    fprintf(stderr, "%dx%d: %d frames\n", width, height, count);
    win_video_stop();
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
