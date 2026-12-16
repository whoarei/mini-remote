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
        fprintf(stderr, "Audio transport test failed: %s\n", what);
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
void run(const char *ip, bool host) {
    require(mini_init(ip, host, host ? 11 : 13) >= 0, "peer init");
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
    if (host) {
        expect(0, "subscribe");
        const std::string invalid(1101, 'x');
        require(mini_send(4, invalid.data(), 8, 0) < 0, "short frame accepted");
        require(mini_send(4, invalid.data(), 1101, 0) < 0, "oversized frame accepted");
        require(mini_send(0, "ready", 5, 0) >= 0, "control response");
    } else {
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
    require(mini_ready() == 1 && mini_video_drops() == 0, "audio disrupted peer");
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
} // namespace

int main(int argc, char **argv) {
    checkBacklog();
    const char *ip = argc > 1 ? argv[1] : "127.0.0.1";
    std::thread sender(run, ip, true);
    run(ip, false);
    sender.join();
    puts("Audio data channel and bidirectional control passed");
}
