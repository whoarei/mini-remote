#pragma once
#include <windows.h>
#include <memory>

// A relative WaitFor... timeout can round up to a full Windows clock
// tick. Keep a reusable high-resolution timer alongside the wake event.
namespace short_wait {
struct Close {
    void operator()(HANDLE h) const { CloseHandle(h); }
};
using Handle = std::unique_ptr<void, Close>;
class Timer {
    Handle timer{CreateWaitableTimerExW(nullptr, nullptr, CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                                        TIMER_MODIFY_STATE | SYNCHRONIZE)};

  public:
    DWORD wait(HANDLE signal, unsigned ms, HANDLE extra = nullptr) const {
        LARGE_INTEGER due{};
        due.QuadPart = -10000LL * ms;
        if (!signal || !timer || !SetWaitableTimer(timer.get(), &due, 0, nullptr, nullptr, FALSE))
            return WAIT_FAILED;
        HANDLE waits[] = {signal, timer.get(), extra};
        return WaitForMultipleObjects(extra ? 3 : 2, waits, FALSE, INFINITE);
    }
};
} // namespace short_wait
