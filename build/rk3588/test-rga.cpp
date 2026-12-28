// Real DMA-BUF -> RGA -> MPP, with synthetic KMS frames and a local consumer.
// This test never opens a display or a DRM scanout device.
#define main capture_worker_main
#include "../../native/rk_capture.cpp"
#undef main
#include <linux/dma-buf.h>
#include <linux/dma-heap.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <vector>

constexpr unsigned left = 4096, width = 1920, height = 1080;
constexpr unsigned pitch = (left + width) * 4, rows = 2160;

// Use a new fd for each scanout. Its number can be recycled between flips.
drmModePlanePtr drmModeGetPlane(int, uint32_t) {
    auto plane = new drmModePlane{};
    plane->crtc_id = plane->fb_id = 1;
    return plane;
}
void drmModeFreePlane(drmModePlanePtr p) { delete p; }
drmModeFB2Ptr drmModeGetFB2(int, uint32_t) {
    auto fb = new drmModeFB2{};
    fb->width = left + width;
    fb->height = rows;
    fb->pitches[0] = pitch;
    fb->handles[0] = 1;
    fb->pixel_format = DRM_FORMAT_XRGB8888;
    return fb;
}
void drmModeFreeFB2(drmModeFB2Ptr fb) { delete fb; }
int drmCloseBufferHandle(int, uint32_t) { return 0; }
int drmPrimeHandleToFD(int fd, uint32_t, uint32_t, int *out) {
    *out = fcntl(fd, F_DUPFD_CLOEXEC, 0);
    return *out < 0 ? -1 : 0;
}

static void sync_buffer(int fd, uint64_t flags) {
    dma_buf_sync sync{flags};
    ok(ioctl(fd, DMA_BUF_IOCTL_SYNC, &sync), "DMA-BUF sync");
}

static void allocate(FD &buffer, bool white) {
    FD heap{open("/dev/dma_heap/system", O_RDONLY | O_CLOEXEC)};
    require(heap.fd >= 0, "open DMA heap");
    dma_heap_allocation_data data{};
    data.len = pitch * rows;
    data.fd_flags = O_RDWR | O_CLOEXEC;
    ok(ioctl(heap.fd, DMA_HEAP_IOCTL_ALLOC, &data), "allocate frame");
    buffer.fd = int(data.fd);
    auto pixels = static_cast<uint8_t *>(
        mmap(nullptr, data.len, PROT_READ | PROT_WRITE, MAP_SHARED, buffer.fd, 0));
    require(pixels != MAP_FAILED, "map frame");
    sync_buffer(buffer.fd, DMA_BUF_SYNC_START | DMA_BUF_SYNC_WRITE);
    memset(pixels, 0, data.len);
    if (white)
        for (unsigned y = 0; y < height; ++y)
            memset(pixels + y * pitch + left * 4, 255, width * 4);
    sync_buffer(buffer.fd, DMA_BUF_SYNC_END | DMA_BUF_SYNC_WRITE);
    ok(munmap(pixels, data.len), "unmap frame");
}

int main(int argc, char **argv) try {
    const std::string mode = argc == 2 ? argv[1] : "";
    require(mode == "hevc60" || mode == "avc60" || mode == "avc30", "expected hevc60, avc60 or avc30");
    FD white, black;
    allocate(white, true);
    allocate(black, false);
    View v{left, 0, width, height, width, height, mode == "avc30" ? 30U : 60U, 16, mode == "hevc60"};
    Encoder enc;
    enc.init(v);
    int pair[2];
    ok(socketpair(AF_UNIX, SOCK_STREAM, 0, pair), "socketpair");
    FD tx{pair[0]}, rx{pair[1]};
    timeval timeout{2, 0};
    ok(setsockopt(tx.fd, SOL_SOCKET, SO_SNDTIMEO, &timeout, sizeof timeout), "send timeout");
    auto y = static_cast<uint8_t *>(mpp_buffer_get_ptr(enc.buf));
    require(y, "map output");
    const int fd = mpp_buffer_get_fd(enc.buf);
    std::vector<uint8_t> packet;
    for (unsigned i = 0; i < 300; ++i) {
        const bool bright = i % 2 == 0;
        require(enc.encode(bright ? white.fd : black.fd, 1, v, tx.fd, 1000000LL * i / v.fps), "skipped");
        uint32_t len = 0;
        require(recv(rx.fd, &len, sizeof len, MSG_WAITALL) == sizeof len && len > 4 &&
                    len <= video_limits::MaxFrame,
                "packet length");
        packet.resize(len);
        require(recv(rx.fd, packet.data(), len, MSG_WAITALL) == len, "packet");
        sync_buffer(fd, DMA_BUF_SYNC_START | DMA_BUF_SYNC_READ);
        const int first = y[16 * enc.stride + 16];
        const int last = y[(height - 16) * enc.stride + width - 16];
        sync_buffer(fd, DMA_BUF_SYNC_END | DMA_BUF_SYNC_READ);
        require(bright ? first > 220 && last > 220 : first < 30 && last < 30, "wrong crop or stale frame");
    }
    printf("%s: 300 frames OK\n", mode.c_str());
    return 0;
} catch (const std::exception &e) {
    fprintf(stderr, "test-rga: %s\n", e.what());
    return 1;
}
