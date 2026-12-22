#pragma once
#include "video_rtp.hpp"
#include <algorithm>
#include <chrono>
#include <map>
#include <set>

namespace video_rtp {
using Clock = std::chrono::steady_clock;
using Packet = std::span<const uint8_t>;
struct Stats {
    uint32_t received = 0, missing = 0, requested = 0, recovered = 0, pli = 0;
};

// Out-of-order packets are held across frame boundaries so a missing marker
// can be repaired too. Only advance past a hole after the repair deadline.
class Feedback {
    uint64_t next = 0;
    uint64_t lastReport = 0;
    uint32_t totalMissing = 0, previousMissing = 0;
    std::map<uint64_t, std::vector<uint8_t>> pending;
    std::set<uint64_t> requested;
    Clock::time_point gap{}, lastPli{};
    unsigned attempts = 0;
    uint32_t media = 0;

    static uint32_t word(Packet p, size_t i) {
        return uint32_t(p[i]) << 24 | uint32_t(p[i + 1]) << 16 | uint32_t(p[i + 2]) << 8 | p[i + 3];
    }
    static void append(std::vector<uint8_t> &v, uint32_t n) {
        v.insert(v.end(), {uint8_t(n >> 24), uint8_t(n >> 16), uint8_t(n >> 8), uint8_t(n)});
    }
    std::vector<uint8_t> report(uint8_t type) const {
        std::vector<uint8_t> v{0x81, type, 0, 2};
        append(v, local);
        append(v, media);
        return v;
    }
    template <class Emit> void drain(bool expire, Emit emit) {
        while (!pending.empty()) {
            auto it = pending.begin();
            if (it->first != next && !expire)
                break;
            const auto skipped = uint32_t(it->first - next);
            totalMissing += skipped;
            stats.missing += skipped;
            next = it->first + 1;
            emit(Packet(it->second));
            pending.erase(it);
        }
        if (pending.empty()) {
            attempts = 0;
            requested.clear();
        }
    }

  public:
    uint32_t local = 0;
    Stats stats;
    // With the C API a raw receive track is needed to send generic NACKs.
    // Reply to sender reports on that same track (RFC 3550, one report block).
    std::vector<uint8_t> receiverReport(Packet sr) {
        if (sr.size() < 28 || sr[1] != 200 || (sr[0] >> 6) != 2)
            return {};
        media = word(sr, 4);
        auto v = report(201);
        v[3] = 7;
        const auto fraction = std::min<uint64_t>(255, uint64_t(totalMissing - previousMissing) * 256 /
                                                          std::max<uint64_t>(1, next - lastReport));
        previousMissing = totalMissing;
        lastReport = next;
        append(v, uint32_t(fraction << 24) | std::min(totalMissing, 0x7fffffu));
        append(v, next ? uint32_t(next - 1) : 0);
        append(v, 0);
        append(v, word(sr, 10));
        append(v, 0);
        return v;
    }
    template <class Emit> void push(Packet p, bool hevc, Clock::time_point now, Emit emit) {
        if (p.size() <= 12 || p.size() > 1200 || p[0] != 0x80 ||
            (p[1] & 127) != (hevc ? HevcPayload : AvcPayload))
            return;
        media = word(p, 8);
        const uint16_t delta = uint16_t((p[2] << 8 | p[3]) - uint16_t(next));
        if (delta >= 0x8000)
            return;
        const auto seq = next + delta;
        if (pending.contains(seq))
            return;
        ++stats.received;
        if (requested.erase(seq))
            ++stats.recovered;
        if (delta == 0) {
            ++next;
            emit(p);
            drain(false, emit);
        } else {
            if (pending.empty())
                gap = now;
            pending.emplace(seq, std::vector<uint8_t>(p.begin(), p.end()));
            if (delta >= 1024)
                drain(true, emit);
        }
    }
    template <class Emit> std::vector<uint8_t> poll(Clock::time_point now, Emit emit) {
        using namespace std::chrono_literals;
        if (pending.empty())
            return {};
        if (now - gap >= 35ms) {
            drain(true, emit);
            return {};
        }
        if (attempts >= 2 || now - gap < (attempts ? 17ms : 2ms))
            return {};
        ++attempts;
        auto nack = report(205);
        // RFC 4585 Generic NACK. A PID and 16-bit mask identify up to 17 packets.
        unsigned count = 0;
        for (auto seq = next; seq < pending.rbegin()->first && count < 32; ++seq) {
            if (pending.contains(seq))
                continue;
            const auto pid = seq;
            uint16_t mask = 0;
            requested.insert(seq);
            ++count;
            while (seq + 1 < pending.rbegin()->first && seq - pid < 16 && count < 32) {
                ++seq;
                if (!pending.contains(seq)) {
                    mask |= uint16_t(1u << (seq - pid - 1));
                    requested.insert(seq);
                    ++count;
                }
            }
            append(nack, uint32_t(uint16_t(pid)) << 16 | mask);
        }
        stats.requested += count;
        nack[3] = uint8_t(nack.size() / 4 - 1);
        return nack;
    }
    std::vector<uint8_t> refresh(Clock::time_point now) {
        if (now - lastPli < std::chrono::milliseconds(350))
            return {};
        lastPli = now;
        ++stats.pli;
        return report(206);
    }
};
} // namespace video_rtp
