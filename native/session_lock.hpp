#pragma once
#include <windows.h>
#include <wtsapi32.h>

namespace machine {
enum class SessionLock { Unknown, Locked, Unlocked };

// WTSActive describes connectivity. It doesn't mean that the user has
// unlocked the workstation. Never interpret a failed query as an unlock.
inline SessionLock sessionLock(DWORD session) {
    LPWSTR data = nullptr;
    DWORD bytes = 0;
    if (!WTSQuerySessionInformationW(WTS_CURRENT_SERVER_HANDLE, session, WTSSessionInfoEx, &data, &bytes))
        return SessionLock::Unknown;
    const auto info = reinterpret_cast<const WTSINFOEXW *>(data);
    auto result = SessionLock::Unknown;
    if (info && bytes >= sizeof(WTSINFOEXW) && info->Level == 1) {
        const auto &state = info->Data.WTSInfoExLevel1;
        if ((session == WTS_CURRENT_SESSION || state.SessionId == session) && state.SessionState == WTSActive) {
            if (state.SessionFlags == WTS_SESSIONSTATE_UNLOCK)
                result = SessionLock::Unlocked;
            else if (state.SessionFlags == WTS_SESSIONSTATE_LOCK)
                result = SessionLock::Locked;
        }
    }
    WTSFreeMemory(data);
    return result;
}
} // namespace machine
