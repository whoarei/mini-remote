// Exercise the poll contract on Linux without requiring an RK3588 or a display.
#include "../native/capture_sync.hpp"
#include <cassert>
#include <sys/socket.h>
#include <unistd.h>

int main() {
    int peer[2];
    assert(socketpair(AF_UNIX, SOCK_STREAM, 0, peer) == 0);
    int attempts = 0;
    assert(CaptureSync::wait_for_plane(peer[0], [&] { return ++attempts; }) == 1);
    attempts = 0;
    assert(CaptureSync::wait_for_plane(peer[0], [&] { return ++attempts == 3 ? 56 : 0; }) == 56);
    assert(attempts == 3);
    // A disconnected display must not keep a capture worker alive indefinitely.
    assert(CaptureSync::wait_for_plane(peer[0], [] { return 0; }) == 0);
    close(peer[1]);
    attempts = 0;
    assert(CaptureSync::wait_for_plane(peer[0], [&] {
               ++attempts;
               return 0;
           }) == 0);
    assert(attempts == 1);
    close(peer[0]);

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
