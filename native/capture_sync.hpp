#pragma once
#include <chrono>
#include <cstdint>
#include <poll.h>

struct CaptureSync {
    unsigned waits = 0, skips = 0;

    // X can acknowledge DPMS On before KMS has rebound the desktop plane.
    // Keep the wait in the worker so the host continues to service the peer.
    template <class Probe> static uint32_t wait_for_plane(int sock, Probe probe) {
        using namespace std::chrono;
        auto deadline = steady_clock::now() + milliseconds(600);
        for (;;) {
            if (auto plane = probe())
                return plane;
            if (steady_clock::now() >= deadline)
                return 0;
            pollfd peer{sock, POLLRDHUP, 0};
            if (poll(&peer, 1, 20) != 0)
                return 0;
        }
    }

    // KMS can expose the next framebuffer while the compositor is still
    // writing it. POLLIN on the DMA-BUF waits for its implicit write fence.
    // RGA's IM_SYNC only waits for our own conversion to finish.
    bool ready(int fd, unsigned fps = 30) {
        pollfd source{fd, POLLIN, 0};
        int result = poll(&source, 1, 0);
        if (result == 0) {
            ++waits;
            // Leave time for RGA and MPP, even at 60 fps (9 ms fence wait).
            int budget = fps > 30 ? 1000 / int(fps) - 7 : 26;
            result = poll(&source, 1, budget > 0 ? budget : 0);
        }
        if (result == 1 && source.revents == POLLIN)
            return true;
        // Timeout, interruption or a failed fence: never read a partial frame.
        ++skips;
        return false;
    }
};
