// One peer per calling thread. libdatachannel callbacks run on library threads
// and acquire a strong reference using a unique, never dereferenced token.
#include <memory>
#include <unordered_map>
#include <rtc/rtc.h>
#include <atomic>
#include <chrono>
#include <cstdint>
#include <cstring>
#include <deque>
#include <mutex>
#include <string>
#include <thread>
#include <vector>
#include "video_feedback.hpp"
#ifdef _WIN32
#define WIN32_LEAN_AND_MEAN
#define NOMINMAX
#include <windows.h>
#include <timeapi.h>
#include "short_wait.hpp"
#pragma comment(lib, "winmm.lib")
#elif defined(__linux__) && !defined(__ANDROID__)
#include <sys/eventfd.h>
#include <unistd.h>
#endif

namespace {
struct Packet {
    std::vector<char> data;
    uint32_t timestamp;
};
struct Connection {
#ifdef _WIN32
    // The receive loop and NACK poll both need sub-frame sleeps. Scope the
    // timer request to active peers, independently of video transmission.
    const bool fineTimer = timeBeginPeriod(1) == TIMERR_NOERROR;
    short_wait::Timer timer;
    short_wait::Handle wake{CreateEventW(nullptr, FALSE, FALSE, nullptr)};
    ~Connection() {
        if (fineTimer)
            timeEndPeriod(1);
    }
#elif defined(__linux__) && !defined(__ANDROID__)
    const int wake = eventfd(0, EFD_NONBLOCK | EFD_CLOEXEC);
    ~Connection() {
        if (wake >= 0)
            close(wake);
    }
#endif
    void notify() {
#ifdef _WIN32
        if (wake)
            SetEvent(wake.get());
#elif defined(__linux__) && !defined(__ANDROID__)
        if (wake >= 0)
            eventfd_write(wake, 1);
#endif
    }
    std::mutex lock;
    std::deque<Packet> queue[5];
    std::atomic<bool> gathered{false};
    enum Failure {
        PeerFailed = -2,
        PeerClosed = -3,
        InvalidMessage = -4,
        ControlOverflow = -5,
        TrackError = -6
    };
    std::atomic<int> failed{0};
    void fail(Failure reason) {
        int expected = 0;
        failed.compare_exchange_strong(expected, reason);
    }
    // Only a fresh random-access picture can restore inter-frame prediction after a gap.
    // Keep the control channel alive and never let video memory grow with a stall.
    bool waitingForIdr[2]{};
    video_rtp::Receiver video[2];
    video_rtp::Feedback feedback[2];
    std::atomic<bool> refresh[2]{};
    uint32_t videoDrops = 0, incomplete = 0;
    static bool containsIdr(const char *bytes, int n, bool hevc) {
        for (int i = 3; i < n; i++) {
            int type = (static_cast<unsigned char>(bytes[i]) >> 1) & 63;
            if ((hevc ? (type >= 16 && type <= 21) : (bytes[i] & 31) == 5) && bytes[i - 1] == 1 &&
                bytes[i - 2] == 0 && bytes[i - 3] == 0)
                return true;
        }
        return false;
    }
    std::atomic<int> track[2]{{-1}, {-1}};
    int pc = -1, dc[3] = {-1, -1, -1};
    void enqueue(int stream, const char *ptr, int n, uint32_t ts) {
        if (stream == 4) {
            // Opus is independently paced. Never stall input or request an IDR on an audio gap.
            if (n < 9 || n > 1100)
                return;
            std::lock_guard<std::mutex> guard(lock);
            auto &q = queue[4];
            if (q.size() == 6)
                q.pop_front();
            q.push_back({{ptr, ptr + n}, ts});
            return;
        }
        if (n <= 0 || n > 8192) {
            fail(InvalidMessage);
            return;
        }
        std::lock_guard guard(lock);
        auto &q = queue[stream];
        if (stream == 1)
            q.clear();
        else if (q.size() >= 128) {
            fail(ControlOverflow);
            return;
        }
        q.push_back({{ptr, ptr + n}, ts});
        notify();
    }
    void assemble(bool hevc, video_rtp::Packet packet) {
        auto &q = queue[2 + hevc];
        auto &waiting = waitingForIdr[hevc];
        auto reset = [&] {
            videoDrops += uint32_t(q.size());
            q.clear();
            waiting = true;
        };
        video[hevc].push(
            packet, hevc,
            [&] {
                reset();
                ++incomplete;
                ++videoDrops;
            },
            [&](std::vector<char> bytes, uint32_t ts) {
                if (q.size() >= 8)
                    reset();
                if (waiting && !containsIdr(bytes.data(), int(bytes.size()), hevc)) {
                    ++videoDrops;
                    return;
                }
                waiting = false;
                q.push_back({std::move(bytes), ts});
                notify(); // Once per complete picture, never per RTP fragment.
            });
    }
    void receiveVideo(bool hevc, video_rtp::Packet packet) {
        std::lock_guard guard(lock);
        feedback[hevc].push(packet, hevc, video_rtp::Clock::now(),
                            [&](auto data) { assemble(hevc, data); });
    }
    void pollVideo(bool hevc) {
        std::vector<uint8_t> nack, pli;
        {
            std::lock_guard guard(lock);
            auto now = video_rtp::Clock::now();
            nack = feedback[hevc].poll(now, [&](auto data) { assemble(hevc, data); });
            if (waitingForIdr[hevc])
                pli = feedback[hevc].refresh(now);
        }
        for (const auto *msg : {&nack, &pli})
            if (!msg->empty())
                rtcSendMessage(track[hevc], reinterpret_cast<const char *>(msg->data()),
                               int(msg->size()));
    }
};
std::mutex lifecycle, registryLock;
std::unordered_map<void *, std::shared_ptr<Connection>> registry;
thread_local std::shared_ptr<Connection> current;
uintptr_t nextToken = 0;
thread_local void *token = nullptr;
std::shared_ptr<Connection> lookup(void *key) {
    std::lock_guard guard(registryLock);
    auto it = registry.find(key);
    return it == registry.end() ? nullptr : it->second;
}
void RTC_API videoPacket(int tr, const char *data, int n, void *key) {
    auto c = lookup(key);
    if (!c || n < 2)
        return;
    const bool hevc = tr == c->track[1];
    video_rtp::Packet packet{reinterpret_cast<const uint8_t *>(data), size_t(n)};
    if (packet[1] == 200) {
        std::vector<uint8_t> rr;
        {
            std::lock_guard guard(c->lock);
            rr = c->feedback[hevc].receiverReport(packet);
        }
        if (!rr.empty())
            rtcSendMessage(tr, reinterpret_cast<const char *>(rr.data()), int(rr.size()));
    } else {
        c->receiveVideo(hevc, packet);
    }
}
void RTC_API requestRefresh(int tr, void *key) {
    if (auto c = lookup(key)) {
        c->refresh[tr == c->track[1]] = true;
        c->notify();
    }
}
void RTC_API message(int id, const char *b, int n, void *key) {
    if (auto c = lookup(key))
        c->enqueue(id == c->dc[0] ? 0 : id == c->dc[1] ? 1 : 4, b, n, 0);
}
void RTC_API incoming(int, int tr, void *key) {
    auto c = lookup(key);
    char mid[32]{};
    bool hevc = rtcGetTrackMid(tr, mid, sizeof mid) >= 0 && std::strcmp(mid, "hevc") == 0;
    int empty = -1;
    if (!c || !c->track[hevc].compare_exchange_strong(empty, tr)) {
        rtcDeleteTrack(tr);
        if (c)
            c->fail(Connection::TrackError);
        return;
    }
    if (rtcSetMessageCallback(tr, videoPacket) < 0)
        c->fail(Connection::TrackError);
}
void RTC_API state(int, rtcState s, void *key) {
    if (auto c = lookup(key)) {
        if (s == RTC_FAILED)
            c->fail(Connection::PeerFailed);
        if (s == RTC_CLOSED)
            c->fail(Connection::PeerClosed);
    }
}
void RTC_API gather(int, rtcGatheringState s, void *key) {
    if (auto c = lookup(key); c && s == RTC_GATHERING_COMPLETE)
        c->gathered = true;
}
} // namespace
#define TRY(expr)                                                                                        \
    do {                                                                                                 \
        if ((expr) < 0)                                                                                  \
            return -__LINE__;                                                                            \
    } while (0)
extern "C" int mini_init(const char *ip, int sender, uint32_t ssrc) {
    std::lock_guard guard(lifecycle);
    current = std::make_shared<Connection>();
    token = reinterpret_cast<void *>(++nextToken);
    {
        std::lock_guard registration(registryLock);
        registry.emplace(token, current);
    }
    if (registry.size() == 1)
        rtcInitLogger(RTC_LOG_NONE, nullptr);
    rtcConfiguration cfg{};
    cfg.bindAddress = ip;
    cfg.disableAutoNegotiation = true;
    cfg.forceMediaTransport = true;
    cfg.maxMessageSize = 8192;
    cfg.mtu = 1200;
    TRY(current->pc = rtcCreatePeerConnection(&cfg));
    rtcSetUserPointer(current->pc, token);
    TRY(rtcSetGatheringStateChangeCallback(current->pc, gather));
    TRY(rtcSetStateChangeCallback(current->pc, state));
    if (sender) {
        for (int i = 0; i < sender; ++i) {
            rtcTrackInit media{};
            media.direction = RTC_DIRECTION_SENDONLY;
            media.codec = i ? RTC_CODEC_H265 : RTC_CODEC_H264;
            media.payloadType = i ? video_rtp::HevcPayload : video_rtp::AvcPayload;
            media.ssrc = i ? ssrc ^ 0x80000000u : ssrc;
            media.mid = i ? "hevc" : "video";
            media.name = "desktop";
            media.msid = "mini";
            media.trackId = i ? "display-hevc" : "display";
            media.profile = i ? "profile-id=1;tier-flag=1;level-id=153"
                              : "profile-level-id=640034;packetization-mode=1;level-asymmetry-allowed=1";
            int tr = rtcAddTrackEx(current->pc, &media);
            TRY(tr);
            current->track[i] = tr;
            rtcPacketizerInit p{};
            p.ssrc = media.ssrc;
            p.cname = "desktop";
            p.payloadType = uint8_t(media.payloadType);
            p.clockRate = 90000;
            p.maxFragmentSize = 1100;
            p.nalSeparator = RTC_NAL_SEPARATOR_START_SEQUENCE;
            TRY(i ? rtcSetH265Packetizer(tr, &p) : rtcSetH264Packetizer(tr, &p));
            TRY(rtcChainRtcpSrReporter(tr));
            // A single large IDR can span thousands of RTP packets.
            TRY(rtcChainRtcpNackResponder(tr, video_limits::RetransmitPackets));
            TRY(rtcChainPliHandler(tr, requestRefresh));
        }
    } else {
        current->feedback[0].local = ssrc;
        current->feedback[1].local = ssrc ^ 0x80000000u;
        TRY(rtcSetTrackCallback(current->pc, incoming));
    }
    for (int i = 0; i < 3; i++) {
        rtcDataChannelInit d{};
        d.negotiated = true;
        d.manualStream = true;
        d.stream = uint16_t(2 * i);
        d.reliability.unordered = d.reliability.unreliable = (i != 0);
        const char *labels[] = {"control", "pointer", "audio"};
        current->dc[i] = rtcCreateDataChannelEx(current->pc, labels[i], &d);
        if (i == 2 && current->dc[i] < 0)
            continue;
        TRY(current->dc[i]);
        TRY(rtcSetMessageCallback(current->dc[i], message));
    }
    return 0;
}
extern "C" int mini_local(int sender, char *buf, int len) {
    TRY(rtcSetLocalDescription(current->pc, sender ? "offer" : "answer"));
    for (int i = 0; i < 250 && !current->failed && !current->gathered; i++)
        std::this_thread::sleep_for(std::chrono::milliseconds(20));
    if (!current->gathered)
        return -__LINE__;
    return rtcGetLocalDescription(current->pc, buf, len);
}
extern "C" int mini_remote(int sender, const char *desc) {
    return rtcSetRemoteDescription(current->pc, desc, sender ? "answer" : "offer");
}
extern "C" int mini_ready() {
    if (int reason = current->failed.load())
        return reason;
    return current->track[0] >= 0 && rtcIsOpen(current->track[0]) &&
           (current->track[1] < 0 || rtcIsOpen(current->track[1])) && rtcIsOpen(current->dc[0]) &&
           rtcIsOpen(current->dc[1]);
}
extern "C" uint32_t mini_video_drops(uint32_t *incomplete) {
    std::lock_guard guard(current->lock);
    *incomplete = std::exchange(current->incomplete, 0);
    return std::exchange(current->videoDrops, 0);
}
extern "C" void mini_video_stats(int hevc, video_rtp::Stats *stats) {
    std::lock_guard guard(current->lock);
    *stats = std::exchange(current->feedback[hevc != 0].stats, {});
}
extern "C" int mini_refresh() {
    for (int i = 0; i < 2; ++i)
        if (current->refresh[i].exchange(false))
            return i + 1;
    return 0;
}
#if defined(__linux__) && !defined(__ANDROID__)
// Borrowed only by the thread owning the connection, until mini_stop.
extern "C" int mini_wake_fd() { return current ? current->wake : -1; }
#elif defined(_WIN32)
extern "C" bool mini_wait(unsigned ms, HANDLE input) {
    return current && current->timer.wait(current->wake.get(), ms, input) != WAIT_FAILED;
}
#endif
extern "C" bool mini_video_pending(bool hevc) {
    std::lock_guard guard(current->lock);
    return !current->queue[2 + hevc].empty();
}
extern "C" int mini_next(int stream, char *dst, int cap, uint32_t *ts) {
    if (stream == 2 || stream == 3)
        current->pollVideo(stream == 3);
    std::lock_guard<std::mutex> guard(current->lock);
    auto &q = current->queue[stream];
    if (q.empty())
        return 0;
    auto &m = q.front();
    int n = int(m.data.size());
    if (n > cap)
        return -1;
    *ts = m.timestamp;
    std::memcpy(dst, m.data.data(), n);
    q.pop_front();
    return n;
}
extern "C" int mini_send(int stream, const char *data, int size, uint32_t ts) {
    if (stream == 4) {
        int channel = current->dc[2];
        if (channel < 0 || size < 9 || size > 1100 || !rtcIsOpen(channel) ||
            rtcGetBufferedAmount(channel) > 1800)
            return -1;
        return rtcSendMessage(channel, data, size);
    }
    if (stream == 2 || stream == 3) {
        int track = current->track[stream - 2];
        TRY(rtcSetTrackRtpTimestamp(track, ts));
        return rtcSendMessage(track, data, size);
    }
    if (rtcGetBufferedAmount(current->dc[stream]) > 65536)
        return -__LINE__;
    return rtcSendMessage(current->dc[stream], data, size);
}
extern "C" void mini_stop() {
    std::lock_guard guard(lifecycle);
    {
        std::lock_guard registration(registryLock);
        registry.erase(token);
    }
    if (current->pc >= 0)
        rtcClosePeerConnection(current->pc);
    for (int id : current->dc)
        if (id >= 0)
            rtcDeleteDataChannel(id);
    for (auto &tr : current->track)
        if (tr >= 0)
            rtcDeleteTrack(tr);
    if (current->pc >= 0)
        rtcDeletePeerConnection(current->pc);
    current.reset();
    if (registry.empty())
        rtcCleanup();
}
