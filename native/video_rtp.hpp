#pragma once
#include "video_limits.hpp"
#include <cstddef>
#include <cstdint>
#include <span>
#include <utility>
#include <vector>

namespace video_rtp {
constexpr uint8_t AvcPayload = 102, HevcPayload = 104;
using video_limits::MaxFrame;

// libdatachannel 0.25 can return the prefix of an unfinished NAL on a gap
// or timestamp change. Feedback delivers packets in order after trying to
// repair gaps. Never pass a partial access unit to a decoder.
class Receiver {
    std::vector<char> out;
    uint32_t timestamp = 0;
    uint16_t next = 0; // mini_init starts both RTP sequence numbers at zero.
    int fragmented = -1;
    bool started = false, closed = false, damaged = false;

    // Our packetizers send single NALs and FU-A / HEVC FU packets,
    // without aggregation, DONL or RTP header extensions.
    bool append(bool hevc, std::span<const uint8_t> payload) {
        const size_t header = hevc ? 2 : 1;
        const size_t length = payload.size();
        if (length <= header)
            return false;
        auto p = payload.data();
        auto end = p + length;
        const int type = hevc ? (p[0] >> 1) & 63 : p[0] & 31;
        if (type == (hevc ? 49 : 28)) {
            if (length <= header + 1)
                return false;
            const int flags = p[header], nal = flags & (hevc ? 63 : 31);
            if (hevc ? nal >= 48 : nal == 0 || nal >= 24)
                return false;
            const size_t extra = (flags & 0x80) ? 4 + header : 0;
            if (length - header - 1 + extra > MaxFrame - out.size())
                return false;
            if (flags & 0x80) {
                if (fragmented >= 0 || (flags & 0x40))
                    return false;
                fragmented = nal;
                out.insert(out.end(), {0, 0, 0, 1});
                out.push_back(char(hevc ? (p[0] & 0x81) | (nal << 1) : (p[0] & 0xe0) | nal));
                if (hevc)
                    out.push_back(char(p[1]));
            } else if (fragmented != nal) {
                return false;
            }
            if (flags & 0x40)
                fragmented = -1;
            p += header + 1;
        } else {
            if (length + 4 > MaxFrame - out.size() || fragmented >= 0 ||
                (hevc ? type >= 48 : type == 0 || type >= 24))
                return false;
            out.insert(out.end(), {0, 0, 0, 1});
        }
        out.insert(out.end(), p, end);
        return true;
    }

  public:
    template <class Lost, class Ready>
    void push(std::span<const uint8_t> rtp, bool hevc, Lost lost, Ready ready) {
        if (rtp.size() <= 12)
            return;
        const uint16_t seq = uint16_t(rtp[2] << 8 | rtp[3]);
        const uint32_t ts =
            uint32_t(rtp[4]) << 24 | uint32_t(rtp[5]) << 16 | uint32_t(rtp[6]) << 8 | rtp[7];
        if (!started || ts != timestamp) {
            if (started && !closed) {
                lost();
                next = seq; // The previous marker was lost.
            }
            timestamp = ts;
            started = true;
            closed = damaged = false;
            fragmented = -1;
            out.clear();
        }
        if (closed)
            return;
        damaged = damaged || seq != next || !append(hevc, rtp.subspan(12));
        next = uint16_t(seq + 1);
        if (rtp[1] & 0x80) {
            closed = true;
            if (damaged || fragmented >= 0)
                lost();
            else
                ready(std::move(out), ts);
        }
    }
};
} // namespace video_rtp
