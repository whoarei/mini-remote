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

namespace {
struct Packet {
    std::vector<char> data;
    uint32_t timestamp;
};
struct Connection {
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
    std::atomic<uint32_t> videoDrops{0};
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
        if (n <= 0 || n > (stream >= 2 ? 4194304 : 8192)) {
            fail(InvalidMessage);
            return;
        }
        std::lock_guard<std::mutex> guard(lock);
        auto &q = queue[stream];
        if (stream == 1)
            q.clear();
        if (stream >= 2) {
            auto &waiting = waitingForIdr[stream - 2];
            if (q.size() >= 8) {
                videoDrops += uint32_t(q.size());
                q.clear();
                waiting = true;
            }
            if (waiting) {
                if (!containsIdr(ptr, n, stream == 3)) {
                    ++videoDrops;
                    return;
                }
                waiting = false;
            }
        } else if (q.size() >= 128) {
            fail(ControlOverflow);
            return;
        }
        q.push_back({{ptr, ptr + n}, ts});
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
void RTC_API frame(int tr, const char *b, int n, const rtcFrameInfo *info, void *key) {
    if (auto c = lookup(key))
        c->enqueue(tr == c->track[1] ? 3 : 2, b, n, info->timestamp);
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
    int rc = hevc ? rtcSetH265Depacketizer(tr, RTC_NAL_SEPARATOR_LONG_START_SEQUENCE)
                  : rtcSetH264Depacketizer(tr, RTC_NAL_SEPARATOR_LONG_START_SEQUENCE);
    if (rc < 0 || rtcChainRtcpReceivingSession(tr) < 0 || rtcSetFrameCallback(tr, frame) < 0)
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
            media.payloadType = i ? 104 : 102;
            media.ssrc = i ? ssrc ^ 0x80000000u : ssrc;
            media.mid = i ? "hevc" : "video";
            media.name = "desktop";
            media.msid = "mini";
            media.trackId = i ? "display-hevc" : "display";
            media.profile = i ? "profile-id=1"
                              : "profile-level-id=640032;packetization-mode=1;level-asymmetry-allowed=1";
            int tr = rtcAddTrackEx(current->pc, &media);
            TRY(tr);
            current->track[i] = tr;
            rtcPacketizerInit p{};
            p.ssrc = media.ssrc;
            p.cname = "desktop";
            p.payloadType = media.payloadType;
            p.clockRate = 90000;
            p.maxFragmentSize = 1100;
            p.nalSeparator = RTC_NAL_SEPARATOR_START_SEQUENCE;
            TRY(i ? rtcSetH265Packetizer(tr, &p) : rtcSetH264Packetizer(tr, &p));
            TRY(rtcChainRtcpSrReporter(tr));
            TRY(rtcChainRtcpNackResponder(tr, 512));
        }
    } else {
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
extern "C" uint32_t mini_video_drops() { return current->videoDrops.exchange(0); }
extern "C" int mini_next(int stream, char *dst, int cap, uint32_t *ts) {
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
