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
    send(0xfffffffe, 1, false, {0x7c, 0x85, 1});
    require(q.size() == 1 &&
                q.front().data == std::vector<char>{0, 0, 0, 1, 0x67, 42, 0, 0, 0, 1, 0x65, 1, 2},
            "out-of-order multi-NAL assembly");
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
