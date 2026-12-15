// libdatachannel C ABI adapter. One peer per worker process. All callbacks
// write only to bounded process-lifetime queues, never to UI-owned memory.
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
std::mutex lock;
std::deque<Packet> queue[3];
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
// Only a fresh random-access picture can restore H.264 prediction after a gap.
// Keep the control channel alive and never let video memory grow with a stall.
bool waitingForIdr = false;
std::atomic<uint32_t> videoDrops{0};
bool containsIdr(const char *bytes, int n) {
    for (int i = 3; i < n; i++) {
        if ((bytes[i] & 31) == 5 && bytes[i - 1] == 1 && bytes[i - 2] == 0 && bytes[i - 3] == 0)
            return true;
    }
    return false;
}
std::atomic<int> track{-1};
int pc = -1, dc[2] = {-1, -1};
void enqueue(int stream, const char *ptr, int n, uint32_t ts) {
    if (n <= 0 || n > (stream == 2 ? 4194304 : 8192)) {
        fail(InvalidMessage);
        return;
    }
    std::lock_guard<std::mutex> guard(lock);
    auto &q = queue[stream];
    if (stream == 1)
        q.clear();
    if (stream == 2) {
        if (q.size() >= 8) {
            videoDrops += uint32_t(q.size());
            q.clear();
            waitingForIdr = true;
        }
        if (waitingForIdr) {
            if (!containsIdr(ptr, n)) {
                ++videoDrops;
                return;
            }
            waitingForIdr = false;
        }
    } else if (q.size() >= 128) {
        fail(ControlOverflow);
        return;
    }
    q.push_back({{ptr, ptr + n}, ts});
}
void RTC_API frame(int, const char *b, int n, const rtcFrameInfo *info, void *) {
    enqueue(2, b, n, info->timestamp);
}
void RTC_API message(int id, const char *b, int n, void *) { enqueue(id == dc[0] ? 0 : 1, b, n, 0); }
void RTC_API incoming(int, int tr, void *) {
    if (track.exchange(tr) >= 0 ||
        rtcSetH264Depacketizer(tr, RTC_NAL_SEPARATOR_LONG_START_SEQUENCE) < 0 ||
        rtcChainRtcpReceivingSession(tr) < 0 || rtcSetFrameCallback(tr, frame) < 0)
        fail(TrackError);
}
void RTC_API state(int, rtcState s, void *) {
    if (s == RTC_FAILED)
        fail(PeerFailed);
    if (s == RTC_CLOSED)
        fail(PeerClosed);
}
void RTC_API gather(int, rtcGatheringState s, void *) {
    if (s == RTC_GATHERING_COMPLETE)
        gathered = true;
}
} // namespace
#define TRY(expr)                                                                                        \
    do {                                                                                                 \
        if ((expr) < 0)                                                                                  \
            return -__LINE__;                                                                            \
    } while (0)
extern "C" int mini_init(const char *ip, int sender, uint32_t ssrc) {
    rtcInitLogger(RTC_LOG_NONE, nullptr);
    rtcConfiguration cfg{};
    cfg.bindAddress = ip;
    cfg.disableAutoNegotiation = true;
    cfg.forceMediaTransport = true;
    cfg.maxMessageSize = 8192;
    cfg.mtu = 1200;
    TRY(pc = rtcCreatePeerConnection(&cfg));
    rtcSetUserPointer(pc, &pc);
    TRY(rtcSetGatheringStateChangeCallback(pc, gather));
    TRY(rtcSetStateChangeCallback(pc, state));
    if (sender) {
        rtcTrackInit media{};
        media.direction = RTC_DIRECTION_SENDONLY;
        media.codec = RTC_CODEC_H264;
        media.payloadType = 102;
        media.ssrc = ssrc;
        media.mid = "video";
        media.name = "desktop";
        media.msid = "mini";
        media.trackId = "display";
        media.profile = "profile-level-id=640028;packetization-mode=1;level-asymmetry-allowed=1";
        int tr = rtcAddTrackEx(pc, &media);
        TRY(tr);
        track = tr;
        rtcPacketizerInit p{};
        p.ssrc = ssrc;
        p.cname = "desktop";
        p.payloadType = 102;
        p.clockRate = 90000;
        p.maxFragmentSize = 1100;
        p.nalSeparator = RTC_NAL_SEPARATOR_START_SEQUENCE;
        TRY(rtcSetH264Packetizer(tr, &p));
        TRY(rtcChainRtcpSrReporter(tr));
        TRY(rtcChainRtcpNackResponder(tr, 512));
    } else {
        TRY(rtcSetTrackCallback(pc, incoming));
    }
    for (int i = 0; i < 2; i++) {
        rtcDataChannelInit d{};
        d.negotiated = true;
        d.manualStream = true;
        d.stream = uint16_t(2 * i);
        d.reliability.unordered = d.reliability.unreliable = (i == 1);
        TRY(dc[i] = rtcCreateDataChannelEx(pc, i ? "pointer" : "control", &d));
        TRY(rtcSetMessageCallback(dc[i], message));
    }
    return 0;
}
extern "C" int mini_local(int sender, char *buf, int len) {
    TRY(rtcSetLocalDescription(pc, sender ? "offer" : "answer"));
    for (int i = 0; i < 250 && !failed && !gathered; i++)
        std::this_thread::sleep_for(std::chrono::milliseconds(20));
    if (!gathered)
        return -__LINE__;
    return rtcGetLocalDescription(pc, buf, len);
}
extern "C" int mini_remote(int sender, const char *desc) {
    return rtcSetRemoteDescription(pc, desc, sender ? "answer" : "offer");
}
extern "C" int mini_ready() {
    if (int reason = failed.load())
        return reason;
    return track >= 0 && rtcIsOpen(track) && rtcIsOpen(dc[0]) && rtcIsOpen(dc[1]);
}
extern "C" uint32_t mini_video_drops() { return videoDrops.exchange(0); }
extern "C" int mini_next(int stream, char *dst, int cap, uint32_t *ts) {
    std::lock_guard<std::mutex> guard(lock);
    auto &q = queue[stream];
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
    if (stream == 2) {
        TRY(rtcSetTrackRtpTimestamp(track, ts));
        return rtcSendMessage(track, data, size);
    }
    if (rtcGetBufferedAmount(dc[stream]) > 65536)
        return -__LINE__;
    return rtcSendMessage(dc[stream], data, size);
}
extern "C" void mini_stop() {
    if (pc >= 0)
        rtcClosePeerConnection(pc);
    for (int id : dc)
        if (id >= 0)
            rtcDeleteDataChannel(id);
    if (track >= 0)
        rtcDeleteTrack(track);
    if (pc >= 0)
        rtcDeletePeerConnection(pc);
    rtcCleanup();
}
