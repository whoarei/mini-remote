// Exercise the poll contract on Linux without requiring an RK3588 or a display.
#include "../native/capture_sync.hpp"
#include <cassert>
#include <unistd.h>

int main() {
    CaptureSync sync;
    int pipefd[2];
    assert(pipe(pipefd) == 0);
    const int source = pipefd[0], producer = pipefd[1];

    // An unfinished frame must be skipped. A later frame can still succeed.
    assert(!sync.ready(source));
    assert(sync.waits == 1 && sync.skips == 1);
    CaptureSync fast;
    assert(!fast.ready(source, 60) && fast.skips == 1);
    assert(write(producer, "x", 1) == 1);
    assert(sync.ready(source));
    assert(sync.waits == 1 && sync.skips == 1);

    // POLLHUP can arrive together with POLLIN. Do not accept that as success.
    close(producer);
    assert(!sync.ready(source));
    close(source);
    assert(!sync.ready(source));
    assert(sync.waits == 1 && sync.skips == 3);
}
