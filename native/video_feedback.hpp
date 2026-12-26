#pragma once
#include "video_rtp.hpp"
#include <algorithm>
#include <chrono>
#include <map>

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
    struct Gap {
        Clock::time_point detected;
        Clock::time_point lastRequest{};
        unsigned attempts = 0;
    };
    // A burst can expose several unrelated gaps in one large frame. Each
    // packet has its own deadline and two attempts within the reorder window.
    std::map<uint64_t, Gap> holes;
    Clock::time_point nextNack{}, lastPli{};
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
        if (pending.empty())
            holes.clear();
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
        if (auto it = holes.find(seq); it != holes.end()) {
            if (it->second.attempts)
                ++stats.recovered;
            holes.erase(it);
        }
        if (delta == 0) {
            ++next;
            emit(p);
            drain(false, emit);
        } else {
            if (delta < video_limits::ReorderPackets) {
                auto start = pending.empty() ? next : pending.rbegin()->first + 1;
                for (auto missing = start; missing < seq; ++missing)
                    holes.emplace_hint(holes.end(), missing, Gap{now});
            }
            pending.emplace(seq, std::vector<uint8_t>(p.begin(), p.end()));
            if (delta >= video_limits::ReorderPackets)
                drain(true, emit);
        }
    }
    template <class Emit> std::vector<uint8_t> poll(Clock::time_point now, Emit emit) {
        using namespace std::chrono_literals;
        // Expire only the old holes. A new gap at the tail may still be repairable.
        while (!holes.empty() && now - holes.begin()->second.detected >= 35ms) {
            holes.erase(holes.begin());
            ++totalMissing;
            ++stats.missing;
            ++next;
            drain(false, emit);
        }
        if (holes.empty() || now < nextNack)
            return {};

        // RFC 4585 Generic NACK. Continue in the next batch instead of using
        // both attempts on the first 32 gaps and ignoring the rest.
        std::vector<uint8_t> nack;
        unsigned count = 0;
        uint64_t pid = 0;
        uint16_t mask = 0;
        for (auto &[seq, gap] : holes) {
            if (gap.attempts >= 2 || now - gap.detected < 2ms ||
                (gap.attempts && now - gap.lastRequest < 15ms))
                continue;
            if (!count) {
                nack = report(205);
                pid = seq;
            } else if (seq - pid > 16) {
                append(nack, uint32_t(uint16_t(pid)) << 16 | mask);
                pid = seq;
                mask = 0;
            } else {
                mask |= uint16_t(1u << (seq - pid - 1));
            }
            gap.lastRequest = now;
            ++gap.attempts;
            if (++count == 32)
                break;
        }
        if (!count)
            return {};
        nextNack = now + 2ms;
        append(nack, uint32_t(uint16_t(pid)) << 16 | mask);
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
