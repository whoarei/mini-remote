// Local one-session capture worker. No internet sockets, paths, shell commands
// or codec options can be supplied by the peer. Activated by systemd.
#include <xf86drm.h>
#include <xf86drmMode.h>
#include <drm_fourcc.h>
#include <rk_mpi.h>
#include <rk_venc_cfg.h>
#include <im2d.h>
#include <fcntl.h>
#include <unistd.h>
#include <dlfcn.h>
#include <sys/socket.h>
#include <sys/time.h>
#include <poll.h>
#include <chrono>
#include <cstring>
#include <cstdio>
#include <cstdlib>
#include <cstdint>
#include <algorithm>
#include <thread>
#include <stdexcept>
#include <string>
#include <csignal>
#include <ctime>
#include "capture_sync.hpp"
#include "rk_headless.hpp"
#include "video_limits.hpp"
using namespace std::chrono;
namespace {
void require(bool ok, const char *stage) {
    if (!ok)
        throw std::runtime_error(stage);
}
void ok(int result, const char *stage) { require(result == 0, stage); }
struct FD {
    int fd = -1;
    ~FD() {
        if (fd >= 0)
            close(fd);
    }
};
struct View {
    uint32_t x, y, w, h, width, height, fps, mbps, hevc;
};
struct Encoder {
    CaptureSync sync;
    // Record completed frames only. Source waits and skips are counted separately.
    struct {
        microseconds capture{}, convert{}, encode{}, write{};
    } timing;
    video_limits::Recovery recovery;
    MppCtx ctx = nullptr;
    MppApi *api = nullptr;
    MppBufferGroup group = nullptr;
    MppBuffer buf = nullptr;
    rga_buffer_handle_t output = 0;
    MppEncCfg cfg = nullptr;
    MppFrame frame = nullptr;
    int w, h, stride, rows, fps, baseFps;
    int percent = 100, targetKbps = 0;
    ~Encoder() {
        if (ctx && api)
            api->reset(ctx);
        if (frame)
            mpp_frame_deinit(&frame);
        if (cfg)
            mpp_enc_cfg_deinit(cfg);
        if (output)
            releasebuffer_handle(output);
        if (buf)
            mpp_buffer_put(buf);
        if (group)
            mpp_buffer_group_put(group);
        if (ctx)
            mpp_destroy(ctx);
    }
    void init(const View &v) {
        w = v.width;
        h = v.height;
        fps = baseFps = v.fps;
        targetKbps = int(v.mbps) * 1000;
        stride = (w + 15) & ~15;
        rows = (h + 15) & ~15;
        ok(mpp_create(&ctx, &api), "mpp_create");
        const auto coding = v.hevc ? MPP_VIDEO_CodingHEVC : MPP_VIDEO_CodingAVC;
        ok(mpp_init(ctx, MPP_CTX_ENC, coding), "mpp_init");
        ok(mpp_enc_cfg_init(&cfg), "cfg_init");
        ok(api->control(ctx, MPP_ENC_GET_CFG, cfg), "get_cfg");
        auto set = [&](const char *key, int val) { ok(mpp_enc_cfg_set_s32(cfg, key, val), key); };
        set("prep:width", w);
        set("prep:height", h);
        set("prep:hor_stride", stride);
        set("prep:ver_stride", rows);
        set("prep:format", MPP_FMT_YUV420SP);
        set("rc:mode", MPP_ENC_RC_MODE_CBR);
        set("rc:bps_target", v.mbps * 1000000);
        set("rc:bps_min", v.mbps * 875000);
        set("rc:bps_max", v.mbps * 1125000);
        set("rc:qp_init", v.mbps >= 16 ? 18 : 24);
        set("rc:qp_min", 10);
        set("rc:qp_min_i", 10);
        set("rc:qp_max", 48);
        set("rc:qp_max_i", 44);
        set("rc:fps_in_flex", 0);
        set("rc:fps_in_num", fps);
        set("rc:fps_in_denom", 1);
        set("rc:fps_out_flex", 0);
        set("rc:fps_out_num", fps);
        set("rc:fps_out_denom", 1);
        set("rc:gop", fps);
        set("codec:type", coding);
        if (!v.hevc) {
            set("h264:profile", 100);
            const int blocks = ((w + 15) / 16) * ((h + 15) / 16);
            const int perSecond = blocks * baseFps;
            const int level = blocks <= 8192 && perSecond <= 245760 ? 41 :
                              blocks <= 8704 && perSecond <= 522240 ? 42 :
                              blocks <= 22080 && perSecond <= 589824 ? 50 :
                              perSecond <= 983040 ? 51 : 52;
            set("h264:level", level);
            set("h264:cabac_en", 1);
        }
        ok(api->control(ctx, MPP_ENC_SET_CFG, cfg), "set_cfg");
        MppEncHeaderMode hdr = MPP_ENC_HEADER_MODE_EACH_IDR;
        ok(api->control(ctx, MPP_ENC_SET_HEADER_MODE, &hdr), "set_header");
        ok(mpp_buffer_group_get_internal(&group, MPP_BUFFER_TYPE_DRM), "buffer_group");
        ok(mpp_buffer_get(group, &buf, stride * rows * 3 / 2), "buffer_get");
        // Import both DMA-BUFs before scheduling. With bare fds the RK3588
        // driver can pick RGA2 before discovering pages outside its 32-bit range.
        output = importbuffer_fd(mpp_buffer_get_fd(buf), stride, rows, RK_FORMAT_YCbCr_420_SP);
        require(output != 0, "rga_import_dst");
        ok(mpp_frame_init(&frame), "frame_init");
        mpp_frame_set_width(frame, w);
        mpp_frame_set_height(frame, h);
        mpp_frame_set_hor_stride(frame, stride);
        mpp_frame_set_ver_stride(frame, rows);
        mpp_frame_set_fmt(frame, MPP_FMT_YUV420SP);
        mpp_frame_set_buffer(frame, buf);
    }
    void rate(const View &v) {
        fps = v.fps;
        const int64_t ceiling = int64_t(v.mbps) * 1000000;
        const int bps = int(std::min(ceiling * std::min(fps, baseFps) / baseFps, ceiling / 100 * percent));
        targetKbps = bps / 1000;
        auto set = [&](const char *key, int val) { ok(mpp_enc_cfg_set_s32(cfg, key, val), key); };
        set("rc:fps_in_num", fps);
        set("rc:fps_out_num", fps);
        set("rc:gop", fps);
        set("rc:bps_target", bps);
        set("rc:bps_min", bps * 7 / 8);
        set("rc:bps_max", bps * 9 / 8);
        ok(api->control(ctx, MPP_ENC_SET_CFG, cfg), "change_rate");
    }
    bool encode(int drm, uint32_t plane, const View &v, int sock, int64_t pts) {
        const auto begin = steady_clock::now();
        auto p = drmModeGetPlane(drm, plane);
        if (!p)
            return false;
        auto fb = p->crtc_id && p->fb_id ? drmModeGetFB2(drm, p->fb_id) : nullptr;
        drmModeFreePlane(p);
        if (!fb)
            return false;
        uint32_t pitch = fb->pitches[0], width = fb->width, height = fb->height;
        const bool fits = width >= v.x + v.w && height >= v.y + v.h;
        bool valid = fits && fb->pixel_format == DRM_FORMAT_XRGB8888 && fb->offsets[0] == 0 &&
                     fb->modifier == 0 && pitch >= width * 4;
        FD source;
        int ret = valid ? drmPrimeHandleToFD(drm, fb->handles[0], DRM_CLOEXEC, &source.fd) : -1;
        if (fb->handles[0])
            drmCloseBufferHandle(drm, fb->handles[0]);
        drmModeFreeFB2(fb);
        // During a modeset the framebuffer can shrink before RandR moves
        // the monitor. Skip the old crop under the normal one-second limit.
        if (!fits)
            return false;
        ok(ret, "unsupported_framebuffer");
        if (!sync.ready(source.fd, v.fps))
            return false;
        const auto captured = steady_clock::now();
        // KMS may return a different buffer on each flip, even for the same fd number.
        const int pixels = int(pitch / 4);
        auto input = importbuffer_fd(source.fd, pixels, int(height), RK_FORMAT_BGRA_8888);
        require(input != 0, "rga_import_src");
        auto src = wrapbuffer_handle(input, int(width), int(height), RK_FORMAT_BGRA_8888, pixels,
                                     int(height));
        auto dst = wrapbuffer_handle(output, w, h, RK_FORMAT_YCbCr_420_SP, stride, rows);
        im_rect region = {int(v.x), int(v.y), int(v.w), int(v.h)};
        auto status = improcess(src, dst, {}, region, {0, 0, w, h}, {}, IM_SYNC);
        releasebuffer_handle(input); // IM_SYNC has finished reading, including on error.
        require(status == IM_STATUS_SUCCESS, "rga_process");
        const auto converted = steady_clock::now();
        mpp_frame_set_pts(frame, pts);
        ok(api->encode_put_frame(ctx, frame), "put_frame");
        MppPacket pkt = nullptr;
        ok(api->encode_get_packet(ctx, &pkt), "get_packet");
        require(pkt, "empty_packet");
        auto size = mpp_packet_get_length(pkt);
        uint32_t n = uint32_t(size);
        auto push = [&](const void *b, size_t count) {
            auto s = static_cast<const char *>(b);
            while (count) {
                auto wrote = send(sock, s, count, MSG_NOSIGNAL);
                if (wrote <= 0)
                    return false;
                count -= wrote;
                s += wrote;
            }
            return true;
        };
        auto bytes = static_cast<const uint8_t *>(mpp_packet_get_pos(pkt));
        auto outcome = recovery.check(bytes, size, v.hevc != 0);
        if (outcome != video_limits::Recovery::Send) {
            mpp_packet_deinit(&pkt);
            require(outcome != video_limits::Recovery::Failed, "frame_size");
            ok(api->control(ctx, MPP_ENC_SET_IDR_FRAME, nullptr), "request_idr");
            return false;
        }
        const auto encoded = steady_clock::now();
        bool sent = push(&n, 4) && push(bytes, n);
        mpp_packet_deinit(&pkt);
        require(sent, "consumer_gone");
        timing.capture += duration_cast<microseconds>(captured - begin);
        timing.convert += duration_cast<microseconds>(converted - captured);
        timing.encode += duration_cast<microseconds>(encoded - converted);
        timing.write += duration_cast<microseconds>(steady_clock::now() - encoded);
        return true;
    }
};
// Pin the stream to the same active non-root login for its whole lifetime.
// The login ID identifies the seat, not the remote peer; mini-host verifies
// the remote credential before requesting any stream.
bool authorize(int sock, std::string &owner) {
    ucred cred{};
    socklen_t len = sizeof(cred);
    ok(getsockopt(sock, SOL_SOCKET, SO_PEERCRED, &cred, &len), "peer");
    auto lib = dlopen("libsystemd.so.0", RTLD_NOW | RTLD_LOCAL);
    require(lib, "logind");
    auto active =
        reinterpret_cast<int (*)(const char *, char **, uid_t *)>(dlsym(lib, "sd_seat_get_active"));
    auto bus_open = reinterpret_cast<int (*)(void **)>(dlsym(lib, "sd_bus_open_system"));
    auto bus_close = reinterpret_cast<void *(*)(void *)>(dlsym(lib, "sd_bus_unref"));
    auto path_encode =
        reinterpret_cast<int (*)(const char *, const char *, char **)>(dlsym(lib, "sd_bus_path_encode"));
    auto property =
        reinterpret_cast<int (*)(void *, const char *, const char *, const char *, const char *, void *,
                                 char, void *)>(dlsym(lib, "sd_bus_get_property_trivial"));
    uid_t uid = 0;
    char *session = nullptr;
    require(active && active("seat0", &session, &uid) >= 0 && uid != 0 && uid == cred.uid,
            "inactive_user");
    void *bus = nullptr;
    char *path = nullptr;
    int locked = 1;
    require(bus_open && bus_close && path_encode && property && bus_open(&bus) >= 0, "system_bus");
    require(path_encode("/org/freedesktop/login1/session", session, &path) >= 0, "session_path");
    int result = property(bus, "org.freedesktop.login1", path, "org.freedesktop.login1.Session",
                          "LockedHint", nullptr, 'b', &locked);
    if (owner.empty())
        owner = session;
    bool same_session = owner == session;
    bus_close(bus);
    free(path);
    free(session);
    dlclose(lib);
    require(same_session, "session_changed");
    require(result >= 0, "session_state");
    return locked != 0;
}
uint32_t find_plane(int fd, const View &v) {
    auto planes = drmModeGetPlaneResources(fd);
    require(planes, "plane_list");
    uint32_t best = 0;
    for (uint32_t i = 0; i < planes->count_planes; i++) {
        auto p = drmModeGetPlane(fd, planes->planes[i]);
        if (!p)
            continue;
        if (p->fb_id && p->crtc_id) {
            auto fb = drmModeGetFB2(fd, p->fb_id);
            if (fb) {
                if (fb->pixel_format == DRM_FORMAT_XRGB8888 && fb->width >= v.x + v.w &&
                    fb->height >= v.y + v.h)
                    best = p->plane_id;
                if (fb->handles[0])
                    drmCloseBufferHandle(fd, fb->handles[0]);
                drmModeFreeFB2(fb);
            }
        }
        drmModeFreePlane(p);
        if (best)
            break;
    }
    drmModeFreePlaneResources(planes);
    return best;
}
} // namespace
int main() {
    try {
        std::signal(SIGPIPE, SIG_IGN);
        int sock = 0;
        std::string owner;
        bool locked = authorize(sock, owner);
        timeval tv = {2, 0};
        setsockopt(sock, SOL_SOCKET, SO_SNDTIMEO, &tv, sizeof tv);
        setsockopt(sock, SOL_SOCKET, SO_RCVTIMEO, &tv, sizeof tv);
        View v{};
        require(recv(sock, &v, sizeof v, MSG_WAITALL) == sizeof v, "view");
        bool lock_view = (v.hevc & 2U) != 0;
        v.hevc &= ~2U;
        if (lock_view) {
            uint8_t size = 0;
            char session[64];
            require(recv(sock, &size, 1, MSG_WAITALL) == 1 && size && size <= sizeof session &&
                        recv(sock, session, size, MSG_WAITALL) == size &&
                        owner == std::string(session, size),
                    "session_mismatch");
        }
        require(!locked || lock_view, "session_locked");
        // A single retention worker holds the same read lock as an encoder.
        // It cannot send video, change a mode, or outlive the active login.
        if (v.hevc == rk_headless::retain) {
            require(!locked && !lock_view &&
                        !(v.x | v.y | v.w | v.h | v.width | v.height | v.fps | v.mbps) &&
                        rk_headless::supported(rk_headless::read("/sys/firmware/devicetree/base/compatible")),
                    "invalid_retain_request");
            FD holder{open(rk_headless::status, O_RDONLY | O_CLOEXEC)};
            FD singleton{open(rk_headless::enabled, O_RDONLY | O_CLOEXEC)};
            rk_headless::Stream stream;
            require(singleton.fd >= 0 && stream.fd >= 0 && !flock(stream.fd, LOCK_SH | LOCK_NB) &&
                        rk_headless::retainable("/sys/class/drm", holder.fd),
                    "headless_unavailable");
            bool first = flock(singleton.fd, LOCK_EX | LOCK_NB) == 0;
            require(first || errno == EWOULDBLOCK, "retain_lock");
            if (send(sock, "\1", 1, MSG_NOSIGNAL) == 1 && first) {
                shutdown(sock, SHUT_RDWR);
                while (rk_headless::retainable("/sys/class/drm", holder.fd)) {
                    std::this_thread::sleep_for(seconds(1));
                    authorize(sock, owner);
                }
            }
            return 0;
        }
        // A separate, local-only request. It can prepare an output but cannot
        // deliver pixels. A subsequent video socket must authorize independently.
        if (v.hevc == rk_headless::request) {
            require(!(v.x | v.y | v.w | v.h | v.width | v.height | v.fps | v.mbps),
                    "invalid_headless_request");
            FD directory{open(rk_headless::runtime, O_RDONLY | O_DIRECTORY | O_CLOEXEC)};
            rk_headless::Output output;
            require(directory.fd >= 0 && output.enable(), "headless_unavailable");
            if (send(sock, "\1", 1, MSG_NOSIGNAL) == 1) {
                shutdown(sock, SHUT_RDWR);
                output.hold(directory.fd);
            }
            return 0;
        }
        require(v.w >= 64 && v.h >= 64 && v.w <= 8192 && v.h <= 4320 && v.x <= 8192 && v.y <= 4320 &&
                    v.width >= 64 && v.width <= 3840 && v.height >= 64 && v.height <= 2160 &&
                    v.width <= v.w && v.height <= v.h &&
                    !((v.x | v.y | v.w | v.h | v.width | v.height) & 1),
                "invalid_geometry");
        require(v.hevc <= 1 && v.fps >= 10 && v.fps <= 60 &&
                    (v.mbps == 4 || v.mbps == 8 || v.mbps == 16 || v.mbps == 30 ||
                     (v.mbps == 60 && v.width == 3840 && v.height == 2160)),
                "invalid_quality");
        rk_headless::Stream stream;
        FD drm{open("/dev/dri/card0", O_RDWR | O_CLOEXEC)};
        require(drm.fd >= 0, "open_drm");
        ok(drmSetClientCap(drm.fd, DRM_CLIENT_CAP_UNIVERSAL_PLANES, 1), "universal_planes");
        auto plane = CaptureSync::wait_for_plane(sock, [&] { return find_plane(drm.fd, v); });
        require(plane, "no_compatible_plane");
        Encoder enc;
        enc.init(v);
        auto deadline = steady_clock::now();
        auto sample = deadline;
        auto cpu = std::clock();
        int frames = 0;
        auto started = deadline, check = deadline, last_frame = deadline;
        bool streaming = false;
        for (;;) {
            pollfd event{sock, POLLIN, 0};
            if (poll(&event, 1, 0) != 0) {
                uint8_t rate = 0;
                if (recv(sock, &rate, 1, 0) != 1)
                    break;
                if (!rate) {
                    ok(enc.api->control(enc.ctx, MPP_ENC_SET_IDR_FRAME, nullptr), "request_idr");
                } else {
                    if (rate & 0x80) {
                        const int percent = rate & 0x7f;
                        require(percent >= 25 && percent <= 100, "invalid_bitrate");
                        enc.percent = percent;
                    } else {
                        require(rate >= 10 && rate <= enc.baseFps, "invalid_rate");
                        v.fps = rate;
                    }
                    enc.rate(v);
                }
            }
            if (!streaming || steady_clock::now() >= check) {
                locked = authorize(sock, owner);
                require(!locked || lock_view || streaming, "session_locked");
                check = steady_clock::now() + milliseconds(500);
            }
            bool sent = enc.encode(drm.fd, plane, v, sock,
                                   duration_cast<microseconds>(steady_clock::now() - started).count());
            auto now = steady_clock::now();
            if (sent) {
                streaming = true;
                ++frames;
                last_frame = now;
            } else {
                // A busy buffer or a temporarily unbound plane during modeset:
                // retry on the next tick without replaying the last desktop.
                require(now - last_frame < seconds(1), "framebuffer");
            }
            if (now - sample >= seconds(5)) {
                double elapsed = duration<double>(now - sample).count();
                auto t = std::clock();
                const auto mean = [frames](microseconds duration) {
                    return frames ? double(duration.count()) / (frames * 1000.) : 0.;
                };
                fprintf(stderr,
                        "{\"event\":\"capture_stats\",\"pid\":%d,\"fps\":%.2f,\"cpu_pct_one_core\":%.2f,"
                        "\"width\":%u,\"height\":%u,\"target_mbps\":%u,\"target_fps\":%u,"
                        "\"target_kbps\":%d,\"source_waits\":%u,\"source_skips\":%u,"
                        "\"capture_ms\":%.3f,\"convert_ms\":%.3f,\"encode_ms\":%.3f,\"ipc_ms\":%.3f}\n",
                        int(getpid()), frames / elapsed, 100.0 * (t - cpu) / CLOCKS_PER_SEC / elapsed,
                        v.width, v.height, v.mbps, v.fps, enc.targetKbps, enc.sync.waits, enc.sync.skips,
                        mean(enc.timing.capture), mean(enc.timing.convert), mean(enc.timing.encode),
                        mean(enc.timing.write));
                enc.timing = {};
                enc.sync = {};
                cpu = t;
                frames = 0;
                sample = now;
            }
            deadline = std::max(steady_clock::now(), deadline + microseconds(1000000 / v.fps));
            std::this_thread::sleep_until(deadline);
        }
    } catch (const std::exception &e) {
        fprintf(stderr, "mini-capture: %s\n", e.what());
        return 1;
    }
    return 0;
}
