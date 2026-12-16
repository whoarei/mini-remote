// PulseAudio and pipewire-pulse. Each Rust audio worker drives its own
// nonblocking mainloop; no Pulse callback runs on the video or GTK thread.
#include <algorithm>
#include <chrono>
#include <cstdint>
#include <cstring>
#include <dlfcn.h>
#include <memory>
#include <string>
#include <thread>
#include <vector>

namespace {
using namespace std::chrono_literals;
using Clock = std::chrono::steady_clock;
constexpr uint32_t block = 960 * 2 * sizeof(int16_t);
// Stable libpulse.so.0 ABI. Only the public structure prefixes up to the
// fields used below are required. The cross compiler does not need libpulse.
struct SampleSpec {
    int format;
    uint32_t rate;
    uint8_t channels;
};
struct ChannelMap {
    uint8_t channels;
    int positions[32];
};
struct Volume {
    uint8_t channels;
    uint32_t values[32];
};
struct Server {
    const char *user, *host, *version, *name;
    SampleSpec sample;
    const char *default_sink;
};
struct Sink {
    const char *name;
    uint32_t index;
    const char *description;
    SampleSpec sample;
    ChannelMap map;
    uint32_t owner;
    Volume volume;
    int mute;
    uint32_t monitor_index;
    const char *monitor;
};
struct Buffer {
    uint32_t max, target, prebuffer, request, fragment;
};
constexpr int context_ready = 4, stream_ready = 2, no_autospawn = 1;
constexpr int s16le = 3, dont_move = 0x200, adjust_latency = 0x2000;
struct Pulse {
    void *lib = dlopen("libpulse.so.0", RTLD_NOW | RTLD_LOCAL);
    bool valid = lib;
    template <typename F> F symbol(const char *name) {
        auto f = lib ? reinterpret_cast<F>(dlsym(lib, name)) : nullptr;
        if (!f)
            valid = false;
        return f;
    }
#define PA(ret, name, args) ret(*name) args = symbol<decltype(name)>("pa_" #name)
    PA(void *, mainloop_new, ());
    PA(void, mainloop_free, (void *));
    PA(void *, mainloop_get_api, (void *));
    PA(int, mainloop_iterate, (void *, int, int *));
    PA(void *, context_new, (void *, const char *));
    PA(int, context_connect, (void *, const char *, int, const void *));
    PA(int, context_get_state, (const void *));
    PA(void, context_disconnect, (void *));
    PA(void, context_unref, (void *));
    PA(void *, context_get_server_info, (void *, void (*)(void *, const Server *, void *), void *));
    PA(void *, context_get_sink_info_list, (void *, void (*)(void *, const Sink *, int, void *), void *));
    PA(int, operation_get_state, (const void *));
    PA(void, operation_unref, (void *));
    PA(void *, stream_new, (void *, const char *, const SampleSpec *, const ChannelMap *));
    PA(int, stream_connect_playback, (void *, const char *, const Buffer *, int, const Volume *, void *));
    PA(int, stream_connect_record, (void *, const char *, const Buffer *, int));
    PA(int, stream_get_state, (const void *));
    PA(const char *, stream_get_device_name, (const void *));
    PA(int, stream_peek, (void *, const void **, size_t *));
    PA(int, stream_drop, (void *));
    PA(size_t, stream_writable_size, (const void *));
    PA(int, stream_write, (void *, const void *, size_t, void (*)(void *), int64_t, int));
    PA(int, stream_disconnect, (void *));
    PA(void, stream_unref, (void *));
#undef PA
};
struct Device {
    std::string id, name, monitor;
    uint32_t index;
};
struct Session {
    static const Pulse api;
    void *loop = nullptr, *context = nullptr, *stream = nullptr;
    std::vector<Device> devices;
    std::string primary, source;
    bool complete = false;
    uint8_t pending[block]{};
    size_t filled = 0, offset = 0;
    Clock::time_point deadline = Clock::now() + 1200ms;
    ~Session() {
        if (stream) {
            api.stream_disconnect(stream);
            api.stream_unref(stream);
        }
        if (context) {
            api.context_disconnect(context);
            api.context_unref(context);
        }
        if (loop)
            api.mainloop_free(loop);
    }
    bool step() {
        if (Clock::now() >= deadline)
            return false;
        int n = api.mainloop_iterate(loop, 0, nullptr);
        if (!n)
            std::this_thread::sleep_for(2ms);
        return n >= 0 && api.context_get_state(context) <= context_ready;
    }
    bool connect() {
        if (!api.valid || !(loop = api.mainloop_new()))
            return false;
        context = api.context_new(api.mainloop_get_api(loop), "mini-remote");
        if (!context || api.context_connect(context, nullptr, no_autospawn, nullptr) < 0)
            return false;
        while (api.context_get_state(context) != context_ready)
            if (!step())
                return false;
        return true;
    }
    bool wait(void *operation) {
        if (!operation)
            return false;
        while (api.operation_get_state(operation) == 0 && step()) {
        }
        bool done = api.operation_get_state(operation) == 1;
        api.operation_unref(operation);
        return done;
    }
    bool scan() {
        if (!wait(api.context_get_server_info(
                context,
                [](void *, const Server *s, void *arg) {
                    if (s && s->default_sink)
                        static_cast<Session *>(arg)->primary = s->default_sink;
                },
                this)))
            return false;
        if (!wait(api.context_get_sink_info_list(
                context,
                [](void *, const Sink *s, int end, void *arg) {
                    auto &self = *static_cast<Session *>(arg);
                    if (end)
                        self.complete = end > 0;
                    else if (s && s->name && s->monitor && *s->monitor && s->monitor_index != UINT32_MAX)
                        self.devices.push_back(
                            {s->name, s->description ? s->description : s->name, s->monitor, s->index});
                },
                this)) ||
            !complete)
            return false;
        if (devices.empty())
            return true;
        auto it = std::find_if(devices.begin(), devices.end(), [&](auto &d) { return d.id == primary; });
        if (it == devices.end())
            return false; // Never substitute a different default device.
        std::rotate(devices.begin(), it, it + 1);
        return true;
    }
    bool open(const char *id) {
        if (id) {
            if (!scan())
                return false;
            for (auto &d : devices)
                if (d.id == id)
                    source = d.monitor;
            if (source.empty())
                return false;
        }
        SampleSpec spec{s16le, 48000, 2};
        stream = api.stream_new(context, id ? "Desktop audio" : "Remote audio", &spec, nullptr);
        if (!stream)
            return false;
        Buffer buffer{block * 5, block * 2, block, block / 2, block};
        int rc =
            id ? api.stream_connect_record(stream, source.c_str(), &buffer, adjust_latency | dont_move)
               : api.stream_connect_playback(stream, nullptr, &buffer, adjust_latency, nullptr, nullptr);
        if (rc < 0)
            return false;
        while (api.stream_get_state(stream) != stream_ready)
            if (api.stream_get_state(stream) > stream_ready || !step())
                return false;
        return pump();
    }
    bool pump() {
        // A single audio block can require several socket and protocol events.
        for (int i = 0; i < 32; ++i) {
            int n = api.mainloop_iterate(loop, 0, nullptr);
            if (n < 0 || api.stream_get_state(stream) != stream_ready ||
                api.context_get_state(context) != context_ready)
                return false;
            if (!n)
                break;
        }
        // Policy or device removal must never reroute capture to a microphone.
        if (source.empty())
            return true;
        auto name = api.stream_get_device_name(stream);
        return name && source == name;
    }
};
const Pulse Session::api{};
} // namespace

extern "C" int mr_audio_devices(char *dst, int capacity) {
    if (!dst || capacity < 0)
        return -1;
    Session s;
    if (!s.connect() || !s.scan())
        return -1;
    int n = 0;
    for (auto &d : s.devices) {
        std::string name = d.name;
        if (std::any_of(s.devices.begin(), s.devices.end(),
                        [&](auto &other) { return other.id != d.id && other.name == d.name; }))
            name = "#" + std::to_string(d.index) + " " + d.name;
        if (d.id.size() + name.size() + 2 > size_t(capacity - n))
            break;
        for (auto *v : {&d.id, &name}) {
            std::memcpy(dst + n, v->c_str(), v->size() + 1);
            n += int(v->size() + 1);
        }
    }
    return n;
}
extern "C" void *mr_audio_open(const char *id) {
    auto s = std::make_unique<Session>();
    if (!s->connect() || !s->open(id))
        return nullptr;
    return s.release();
}
extern "C" void mr_audio_close(void *ctx) { delete static_cast<Session *>(ctx); }
extern "C" int mr_audio_read(void *ctx, int16_t *pcm) {
    auto &s = *static_cast<Session *>(ctx);
    if (!s.pump())
        return -1;
    for (int i = 0; i < 16 && s.filled < block; ++i) {
        const void *p = nullptr;
        size_t size = 0;
        if (s.api.stream_peek(s.stream, &p, &size) < 0 || size < s.offset)
            return -1;
        if (!size)
            return 0;
        size_t n = std::min(size - s.offset, block - s.filled);
        if (p)
            std::memcpy(s.pending + s.filled, static_cast<const uint8_t *>(p) + s.offset, n);
        else
            std::memset(s.pending + s.filled, 0, n); // Hole in a PulseAudio buffer.
        s.filled += n;
        s.offset += n;
        if (size == s.offset) {
            if (s.api.stream_drop(s.stream) < 0)
                return -1;
            s.offset = 0;
        }
    }
    if (s.filled < block)
        return 0;
    std::memcpy(pcm, s.pending, block);
    s.filled = 0;
    return 1;
}
extern "C" int mr_audio_write(void *ctx, const int16_t *pcm) {
    auto &s = *static_cast<Session *>(ctx);
    if (!s.pump())
        return -1;
    size_t n = s.api.stream_writable_size(s.stream);
    if (n == size_t(-1))
        return -1;
    if (n < block)
        return 0;
    return s.api.stream_write(s.stream, pcm, block, nullptr, 0, 0) < 0 ? -1 : 1;
}
