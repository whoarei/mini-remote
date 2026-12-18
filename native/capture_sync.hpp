#pragma once
#include <poll.h>

struct CaptureSync {
    unsigned waits = 0, skips = 0;

    // KMS can expose the next framebuffer while the compositor is still
    // writing it. POLLIN on the DMA-BUF waits for its implicit write fence.
    // RGA's IM_SYNC only waits for our own conversion to finish.
    bool ready(int fd) {
        pollfd source{fd, POLLIN, 0};
        int result = poll(&source, 1, 0);
        if (result == 0) {
            ++waits;
            // Leave about 7 ms for conversion and encoding at 30 fps.
            result = poll(&source, 1, 26);
        }
        if (result == 1 && source.revents == POLLIN)
            return true;
        // Timeout, interruption or a failed fence: never read a partial frame.
        ++skips;
        return false;
    }
};
