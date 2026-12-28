// Build as one C++20 translation unit, linking libdatachannel. Both peers bind
// locally. No desktop, audio hardware, credentials or external peers are needed.
#include "../native/transport.cpp"
#include <cstdio>
#include <cstdlib>
#include <future>
#include <latch>

namespace {
using namespace std::chrono_literals;
void require(bool ok, const char *what) {
    if (!ok) {
        fprintf(stderr, "Media transport test failed: %s\n", what);
        std::exit(1);
    }
}
template <class F> void waitFor(F condition, const char *what) {
    auto end = std::chrono::steady_clock::now() + 10s;
    while (!condition()) {
        require(std::chrono::steady_clock::now() < end, what);
        std::this_thread::sleep_for(2ms);
    }
}
std::string localSdp(bool host) {
    char sdp[65536]{};
    require(mini_local(host, sdp, sizeof sdp) >= 0, "local SDP");
    std::string description = sdp;
    require(description.find("a=candidate:") != std::string::npos, "missing local ICE candidate");
    if (!host) {
        auto at = description.find("\r\nm=");
        require(at != std::string::npos, "SDP media section");
        description.insert(at + 2, "a=x-mini-opus:1\r\n");
    }
    return description;
}
void expect(int stream, const std::string &data) {
    char buf[1100];
    uint32_t ts = 0;
    int size = 0;
    waitFor([&] { return (size = mini_next(stream, buf, sizeof buf, &ts)) != 0; },
            stream == 4 ? "audio timeout" : "control timeout");
    require(size == int(data.size()) && !memcmp(buf, data.data(), size), "payload mismatch");
}
std::promise<std::string> offer, answer;
std::latch done{2};

// Simulate loss after SRTP and before reassembly. A fragmented
// IDR still has an IDR prefix when its middle or last packet is missing.
void RTC_API losePacket(int tr, const char *data, int n, void *key) {
    const auto *p = reinterpret_cast<const uint8_t *>(data);
    if (n >= 12 && ((p[1] & 127) == 102 || (p[1] & 127) == 104)) {
        static int middle[2]{};
        if ((p[7] == 2 && ++middle[(p[1] & 127) == 104] == 2) || (p[7] == 5 && (p[1] & 128)))
            return;
    }
    videoPacket(tr, data, n, key);
}
void checkVideo(bool host, int stream) {
    for (uint32_t ts = 1; ts <= 7; ++ts) {
        bool delta = ts == 3 || ts == 6;
        std::string bytes("\0\0\0\1", 4);
        if (stream == 2)
            bytes += delta ? "\x41" : "\x65";
        else
            bytes += delta ? "\x02\x01" : "\x26\x01";
        bytes.append(4096, char('a' + ts));
        if (host) {
            if (ts == 4 || ts == 7)
                waitFor([&] { return mini_refresh() == stream - 1; }, "RTCP PLI timeout");
            require(mini_send(stream, bytes.data(), int(bytes.size()), ts) >= 0, "send video");
            if (ts % 3 == 1)
                expect(0, "video");
        } else if (ts % 3 == 1) {
            char buf[8192];
            uint32_t received = 0;
            int size = 0;
            waitFor([&] { return (size = mini_next(stream, buf, sizeof buf, &received)) != 0; },
                    "video recovery timeout");
            require(received == ts && size == int(bytes.size()) && !memcmp(buf, bytes.data(), size),
                    "damaged IDR or dependent picture reached the decoder");
            uint32_t incomplete = 0;
            require(mini_video_drops(&incomplete) == (ts == 1 ? 0u : 2u) &&
                        incomplete == (ts == 1 ? 0u : 1u),
                    "video drop count");
            video_rtp::Stats stats{};
            mini_video_stats(stream == 3, &stats);
            if (ts > 1)
                require(stats.missing == 1 && stats.requested >= 1 && stats.pli == 1,
                        "RTCP feedback counters");
            require(mini_send(0, "video", 5, 0) >= 0, "control during recovery");
        }
    }
}
// Run under netem in an isolated loopback namespace. These losses occur
// before SRTP reception, so the real NACK responder can repair them.
void checkRepair(bool host, int stream, bool netem) {
    std::string bytes("\0\0\0\1", 4);
    bytes += stream == 2 ? "\x65" : "\x26\x01";
    bytes.append(netem ? 48000 : 115000, 'X');
    if (host) {
        expect(0, "start");
        for (uint32_t ts = 1; ts <= 80; ++ts) {
            bytes.back() = char(ts);
            require(mini_send(stream, bytes.data(), int(bytes.size()), ts) >= 0, "send under loss");
            std::this_thread::sleep_for(netem ? 25ms : 33ms);
        }
        require(mini_send(0, "end", 3, 0) >= 0, "end under loss");
        expect(0, "done");
    } else {
        require(mini_send(0, "start", 5, 0) >= 0, "start under loss");
        char buf[120000];
        uint32_t last = 0, ts = 0, frames = 0;
        waitFor(
            [&] {
                int n = mini_next(stream, buf, sizeof buf, &ts);
                if (n) {
                    bytes.back() = char(ts);
                    require(ts > last && n == int(bytes.size()) &&
                                !memcmp(buf, bytes.data(), bytes.size()),
                            "repaired video mismatch");
                    last = ts;
                    ++frames;
                }
                return mini_next(0, buf, sizeof buf, &ts) == 3;
            },
            "loss simulation timeout");
        video_rtp::Stats stats{};
        mini_video_stats(stream == 3, &stats);
        printf("stream=%d frames=%u requested=%u recovered=%u missing=%u\n", stream, frames,
               stats.requested, stats.recovered, stats.missing);
        require(frames >= 70 && (!netem || stats.recovered > 0) && stats.recovered <= stats.requested,
                "no successful NACK recovery");
        require(mini_send(0, "done", 4, 0) >= 0, "confirm under loss");
    }
}
void run(const char *ip, bool host, bool netem, bool paced) {
    require(mini_init(ip, host ? 2 : 0, host ? 11 : 13) >= 0, "peer init");
    if (host) {
        offer.set_value(localSdp(true));
        require(mini_remote(1, answer.get_future().get().c_str()) >= 0, "apply audio-capable answer");
    } else {
        require(mini_remote(0, offer.get_future().get().c_str()) >= 0, "apply offer");
        answer.set_value(localSdp(false));
    }
    waitFor(
        [] {
            int state = mini_ready();
            require(state >= 0, "RTC failure");
            return state == 1;
        },
        "RTC timeout");
    if (netem || paced) {
        checkRepair(host, 2, netem);
        checkRepair(host, 3, netem);
        done.arrive_and_wait();
        mini_stop();
        return;
    }
    if (host) {
        expect(0, "subscribe");
        const std::string invalid(1101, 'x');
        require(mini_send(4, invalid.data(), 8, 0) < 0, "short frame accepted");
        require(mini_send(4, invalid.data(), 1101, 0) < 0, "oversized frame accepted");
        require(mini_send(0, "ready", 5, 0) >= 0, "control response");
    } else {
        for (auto &track : current->track)
            require(rtcSetMessageCallback(track, losePacket) >= 0, "loss injection");
        require(mini_send(0, "subscribe", 9, 0) >= 0, "control request");
        expect(0, "ready");
    }
    for (int size : {9, 248, 1100}) {
        std::string frame(size, '\0');
        frame.front() = 1;
        frame.back() = '\xff';
        if (host) {
            waitFor([&] { return mini_send(4, frame.data(), size, 0) >= 0; }, "send audio");
            expect(0, "ack");
        } else {
            expect(4, frame);
            require(mini_send(0, "ack", 3, 0) >= 0, "control during audio");
        }
    }
    uint32_t incomplete = 0;
    require(mini_ready() == 1 && mini_video_drops(&incomplete) == 0, "audio disrupted peer");
    checkVideo(host, 2);
    checkVideo(host, 3);
    require(mini_ready() == 1, "video loss disrupted peer");
    done.arrive_and_wait();
    mini_stop();
}
void checkBacklog() {
    Connection peer;
    char packet[1101]{};
    peer.enqueue(4, packet, 8, 0);
    peer.enqueue(4, packet, 1101, 0);
    require(peer.queue[4].empty(), "invalid audio enqueued");
    for (uint32_t i = 0; i < 20; ++i)
        peer.enqueue(4, packet, 9, i);
    require(peer.queue[4].size() == 6 && peer.queue[4].front().timestamp == 14 &&
                peer.queue[4].back().timestamp == 19 && !peer.videoDrops && !peer.failed,
            "audio backlog must discard stale packets without affecting video or control");
}

void checkVideoLimits() {
    static_assert(video_limits::MaxFrame == 8 * 1024 * 1024);
    static_assert(video_limits::RetransmitPackets == 8192);
    video_limits::Recovery recovery;
    const uint8_t predicted[]{0, 0, 1, 0x41}, idr[]{0, 0, 1, 0x65};
    require(recovery.check(idr, video_limits::MaxFrame + 1, false) == video_limits::Recovery::Refresh,
            "too big");
    require(recovery.check(predicted, sizeof predicted, false) == video_limits::Recovery::Refresh,
            "predicted after oversize");
    require(recovery.check(idr, sizeof idr, false) == video_limits::Recovery::Send, "restart at IDR");
    const uint8_t cra[] = {0, 0, 0, 1, 0x2a, 1};
    require(recovery.check(cra, sizeof cra, true, sizeof cra - 1) == video_limits::Recovery::Refresh,
            "HEVC too big");
    require(recovery.check(cra, sizeof cra, true) == video_limits::Recovery::Send, "restart at HEVC CRA");
    for (int i = 0; i < 4; ++i)
        require(recovery.check(idr, sizeof idr, false, 3) ==
                    (i == 3 ? video_limits::Recovery::Failed : video_limits::Recovery::Refresh),
                "give up after three failed refreshes");
    for (bool hevc : {false, true}) {
        for (int over : {0, 1}) {
            // A single IDR fragmented into more than 4096 packets still fits the
            // reassembly limit. Reordering distance is separate from frame size.
            video_rtp::Receiver r;
            size_t left = video_limits::MaxFrame - (hevc ? 6 : 5) + over;
            uint16_t seq = 0;
            int lost = 0, complete = 0;
            while (left) {
                auto n = std::min<size_t>(hevc ? 1097 : 1098, left);
                std::vector<uint8_t> b((hevc ? 15 : 14) + n, 42);
                b[0] = 0x80;
                b[1] = uint8_t((hevc ? 104 : 102) | (left == n ? 128 : 0));
                b[2] = uint8_t(seq >> 8);
                b[3] = uint8_t(seq);
                b[12] = hevc ? 0x62 : 0x7c;
                if (hevc)
                    b[13] = 1;
                b[hevc ? 14 : 13] = uint8_t((hevc ? 19 : 5) | (!seq ? 128 : 0) | (left == n ? 64 : 0));
                r.push(
                    b, hevc, [&] { ++lost; },
                    [&](auto bytes, uint32_t) {
                        require(bytes.size() == video_limits::MaxFrame, "exact video limit");
                        ++complete;
                    });
                ++seq;
                left -= n;
            }
            require(lost == over && complete == 1 - over, "video limit handling");
        }
    }
    video_rtp::Feedback f;
    std::vector<uint8_t> packet(14, 0);
    packet[0] = 0x80;
    packet[1] = 102;
    int delivered = 0;
    auto send = [&](unsigned seq) {
        packet[2] = uint8_t(seq >> 8);
        packet[3] = uint8_t(seq);
        f.push(packet, false, video_rtp::Clock::now(), [&](auto) { ++delivered; });
    };
    send(4095);
    require(!delivered, "do not expire inside reorder window");
    send(4096);
    require(delivered == 2 && f.stats.missing == 4095, "expire at reorder boundary");
}

void checkRetransmissions() {
    using Clock = video_rtp::Clock;
    auto start = Clock::time_point{} + 1s;
    video_rtp::Feedback f;
    std::vector<uint16_t> seen;
    auto emit = [&](video_rtp::Packet p) { seen.push_back(uint16_t(p[2] << 8 | p[3])); };
    auto push = [&](uint16_t seq, auto when) {
        uint8_t p[13]{0x80, 102, uint8_t(seq >> 8), uint8_t(seq)};
        f.push(p, false, start + when, emit);
    };
    auto nack = [&](auto when) {
        std::vector<uint16_t> missing;
        auto msg = f.poll(start + when, emit);
        if (!msg.empty()) {
            require(msg.size() >= 16 && msg[1] == 205 && (unsigned(msg[3]) + 1) * 4 == msg.size(),
                    "NACK length");
            for (size_t i = 12; i < msg.size(); i += 4) {
                auto seq = uint16_t(msg[i] << 8 | msg[i + 1]);
                auto flags = uint16_t(msg[i + 2] << 8 | msg[i + 3]);
                missing.push_back(seq);
                for (int bit = 0; bit != 16; ++bit)
                    if (flags & (1 << bit))
                        missing.push_back(uint16_t(seq + bit + 1));
            }
        }
        return missing;
    };

    push(40, 0ms);
    require(nack(1ms).empty(), "allow reordering");
    auto first = nack(2ms);
    require(first.size() == 32 && first.front() == 0 && first.back() == 31 && nack(3ms).empty(),
            "bounded NACK batch");
    auto tail = nack(4ms);
    require(tail.size() == 8 && tail.front() == 32 && tail.back() == 39, "request later holes");
    for (uint16_t seq = 40; seq > 0; --seq)
        if (seq != 5)
            push(seq - 1, 6ms);
    require(nack(16ms).empty() && nack(17ms) == std::vector<uint16_t>{4} && nack(32ms).empty(),
            "only retry still-missing packets once");
    push(42, 33ms);
    require(nack(35ms) == std::vector<uint16_t>{41} && f.stats.missing == 1 && seen.back() == 40,
            "newer hole must retain its own deadline");
    push(41, 36ms);
    push(41, 37ms);
    push(4, 38ms);
    require(seen.size() == 42 && seen.back() == 42 && f.stats.recovered == 40 &&
                f.stats.requested == 42 && f.stats.missing == 1 && nack(80ms).empty(),
            "late and duplicate repairs");
    for (uint32_t i = 43; i < 65534; ++i)
        push(uint16_t(i), 90ms);
    push(1, 91ms);
    require(nack(93ms) == std::vector<uint16_t>{65534, 65535, 0}, "NACK across sequence wrap");
    for (auto seq : {0, 65535, 65534})
        push(uint16_t(seq), 94ms);
    require(seen.back() == 1 && f.stats.recovered == 43 && nack(160ms).empty(),
            "repair across sequence wrap");
}

void checkReassembly() {
    Connection peer;
    auto send = [&](uint32_t ts, uint16_t seq, bool end, std::initializer_list<uint8_t> data) {
        std::vector<uint8_t> rtp{0x80,
                                 uint8_t(102 | (end ? 128 : 0)),
                                 uint8_t(seq >> 8),
                                 uint8_t(seq),
                                 uint8_t(ts >> 24),
                                 uint8_t(ts >> 16),
                                 uint8_t(ts >> 8),
                                 uint8_t(ts),
                                 0,
                                 0,
                                 0,
                                 1};
        rtp.insert(rtp.end(), data);
        peer.receiveVideo(false, rtp);
    };
    auto &q = peer.queue[2];
    send(0xfffffffe, 0, false, {0x67, 42});
    send(0xfffffffe, 2, true, {0x7c, 0x45, 2});
    send(0xfffffffe, 2, true, {0x7c, 0x45, 2});
    require(q.empty(), "early or duplicate marker completed a picture");
#ifdef _WIN32
    require(WaitForSingleObject(peer.wake.get(), 0) == WAIT_TIMEOUT, "partial picture wake");
#elif defined(__linux__) && !defined(__ANDROID__)
    eventfd_t count = 0;
    require(eventfd_read(peer.wake, &count) == -1 && errno == EAGAIN, "partial picture wake");
#endif
    send(0xfffffffe, 1, false, {0x7c, 0x85, 1});
    require(q.size() == 1 &&
                q.front().data == std::vector<char>{0, 0, 0, 1, 0x67, 42, 0, 0, 0, 1, 0x65, 1, 2},
            "out-of-order multi-NAL assembly");
#ifdef _WIN32
    require(WaitForSingleObject(peer.wake.get(), 0) == WAIT_OBJECT_0, "missing picture wake");
    require(WaitForSingleObject(peer.wake.get(), 0) == WAIT_TIMEOUT, "stale picture wake");
    peer.enqueue(0, "button", 6, 0);
    require(WaitForSingleObject(peer.wake.get(), 0) == WAIT_OBJECT_0, "missing control wake");
    peer.enqueue(1, "move", 4, 0);
    require(WaitForSingleObject(peer.wake.get(), 0) == WAIT_OBJECT_0, "missing pointer wake");
#elif defined(__linux__) && !defined(__ANDROID__)
    require(eventfd_read(peer.wake, &count) == 0 && count == 1, "missing picture wake");
    peer.enqueue(0, "button", 6, 0);
    peer.enqueue(1, "move", 4, 0);
    require(eventfd_read(peer.wake, &count) == 0 && count == 2, "missing input wakes");
#endif
    q.clear();
    send(1, 3, true, {0x7c, 0x85, 1});
    send(2, 4, true, {0x41, 2});
    send(3, 5, true, {0x7c, 0x45, 2});
    send(4, 6, true, {0x65, 3});
    send(1, 3, true, {0x41, 2});
    require(q.size() == 1 && q.front().timestamp == 4 && peer.incomplete == 2 && peer.videoDrops == 3,
            "unfinished FU, orphan end, timestamp wrap or late packet");
    q.clear();
    // Cross the 16-bit sequence boundary inside a fragmented picture.
    for (uint32_t seq = 7; seq < 65535; ++seq) {
        send(seq, uint16_t(seq), true, {0x41, 2});
        q.clear();
    }
    send(65535, 65535, false, {0x5c, 0x81, 1});
    send(65535, 0, true, {0x5c, 0x41, 2});
    require(q.size() == 1 && q.front().data == std::vector<char>{0, 0, 0, 1, 0x41, 1, 2} &&
                peer.videoDrops == 3,
            "sequence wrap interrupted video");
    for (uint16_t seq = 1; seq <= 8; ++seq)
        send(65535 + seq, seq, true, {0x41, 1});
    require(q.empty() && peer.videoDrops == 12 && peer.incomplete == 2, "queue overflow recovery");
    send(65544, 9, true, {0x65, 3});
    require(q.size() == 1 && q.front().timestamp == 65544, "IDR after backlog");
}
} // namespace

int main(int argc, char **argv) {
    checkVideoLimits();
    checkRetransmissions();
    checkBacklog();
    checkReassembly();
    const char *ip = argc > 1 ? argv[1] : "127.0.0.1";
    bool netem = argc == 3 && !strcmp(argv[2], "--netem");
    bool paced = argc == 3 && !strcmp(argv[2], "--paced");
    std::thread sender(run, ip, true, netem, paced);
    run(ip, false, netem, paced);
    sender.join();
    puts("Audio, bidirectional control and H.264/H.265 packet loss recovery passed");
}
