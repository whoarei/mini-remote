// Restricted local protocol. The network process sends only bounded display,
// encoding and input requests. No clipboard, files or arbitrary messages.
#include "cursor_capture.hpp"
namespace {
using namespace machine;
DWORD consoleId;
std::wstring selected;
std::atomic<bool> dismissed{false};
std::array<std::atomic<unsigned>, 16> disconnects{};
std::array<unsigned, 16> members{};
enum class DesktopUse { Probe, Control, Indicator };
bool consoleDesktop(DesktopUse use);
// Release held keys/buttons on pipe loss, but never replay input onto
// another desktop. Only the current down state is kept.
bool downKeys[512]{}, downButtons[4]{};
void releaseInput() {
    if (!consoleDesktop(DesktopUse::Probe))
        return;
    for (unsigned short i = 1; i < ARRAYSIZE(downKeys); ++i)
        if (downKeys[i])
            win_inject(1, i, false, 0, 0);
    for (unsigned short i = 1; i < ARRAYSIZE(downButtons); ++i)
        if (downButtons[i])
            win_inject(2, i, false, 0, 0);
}

bool activeSession() {
    return consoleId && consoleId != 0xffffffff && consoleId == WTSGetActiveConsoleSessionId();
}

// Duplicate only the broker's own token. Only the restricted copy leaves this function.
DWORD createAgentToken(DWORD session, Handle &limited) {
    HANDLE raw;
    if (!OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY | TOKEN_DUPLICATE, &raw))
        return GetLastError();
    Handle original(raw);
    // Setting TokenSessionId on the duplicate requires both adjustment rights.
    constexpr DWORD rights = TOKEN_QUERY | TOKEN_DUPLICATE | TOKEN_ASSIGN_PRIMARY |
                             TOKEN_ADJUST_SESSIONID | TOKEN_ADJUST_DEFAULT;
    if (!DuplicateTokenEx(original.get(), rights, nullptr, SecurityImpersonation, TokenPrimary, &raw))
        return GetLastError();
    Handle scoped(raw);
    if (!SetTokenInformation(scoped.get(), TokenSessionId, &session, sizeof(session)))
        return GetLastError();
    if (!CreateRestrictedToken(scoped.get(), DISABLE_MAX_PRIVILEGE, 0, nullptr, 0, nullptr, 0, nullptr,
                               &raw))
        return GetLastError();
    limited.reset(raw);
    return ERROR_SUCCESS;
}

bool lockedOrSigningIn(DWORD session) {
    LPWSTR data = nullptr;
    DWORD size = 0;
    if (WTSQuerySessionInformationW(nullptr, session, WTSUserName, &data, &size)) {
        const bool login = data && size >= sizeof(wchar_t) && !data[0];
        WTSFreeMemory(data);
        if (login)
            return true;
    }
    return sessionLock(session) == SessionLock::Locked;
}

bool consoleDesktop(DesktopUse use) {
    if (!activeSession())
        return false;
    const bool bind = use != DesktopUse::Probe;
    DWORD access = DESKTOP_READOBJECTS;
    if (bind)
        access |= DESKTOP_CREATEWINDOW | DESKTOP_WRITEOBJECTS | DESKTOP_CREATEMENU | DESKTOP_ENUMERATE;
    // On Winlogon, SetCursorPos can work while SendInput silently drops
    // buttons and keys without playback access on the calling thread's desktop.
    if (use == DesktopUse::Control)
        access |= DESKTOP_JOURNALPLAYBACK;
    HDESK desktop = OpenInputDesktop(0, FALSE, access);
    if (!desktop) {
        if (bind)
            reportAgentFailure(L"open_desktop", GetLastError(), consoleId);
        return false;
    }
    wchar_t name[128]{};
    DWORD bytes;
    bool ok = GetUserObjectInformationW(desktop, UOI_NAME, name, sizeof(name), &bytes) &&
              (!_wcsicmp(name, L"Default") || !_wcsicmp(name, L"Winlogon"));
    if (ok && selected.empty() && bind) {
        if (!_wcsicmp(name, L"Winlogon") && !lockedOrSigningIn(consoleId))
            ok = false;
        if (ok)
            selected = name;
    }
    ok = ok && !_wcsicmp(name, selected.c_str());
    if (bind && ok) {
        // Desktop ownership lasts for this one-shot process.
        if (SetThreadDesktop(desktop))
            return true;
        reportAgentFailure(L"bind_desktop", GetLastError(), consoleId);
    }
    CloseDesktop(desktop);
    return !bind && ok;
}
bool bindConsoleThread() { return consoleDesktop(DesktopUse::Control); }
bool defaultDesktop() { return !dismissed && consoleDesktop(DesktopUse::Probe); }
// Resolve the active account locally. The network service never supplies a
// session, account name or SID, and no interactive user's token is opened.
enum class ConsoleUser { Unknown, SignedOut, Owner, Other };
ConsoleUser consoleUser() {
    auto field = [](WTS_INFO_CLASS info) {
        LPWSTR text = nullptr;
        DWORD size = 0;
        std::wstring result;
        if (WTSQuerySessionInformationW(nullptr, consoleId, info, &text, &size)) {
            if (text && size >= sizeof(wchar_t))
                result = text;
            WTSFreeMemory(text);
        }
        return result;
    };
    LPWSTR text = nullptr;
    DWORD bytes = 0;
    if (!WTSQuerySessionInformationW(nullptr, consoleId, WTSUserName, &text, &bytes))
        return ConsoleUser::Unknown;
    const bool valid = text && bytes >= sizeof(wchar_t);
    const std::wstring user = valid ? text : L"";
    WTSFreeMemory(text);
    if (!valid)
        return ConsoleUser::Unknown;
    if (user.empty())
        return ConsoleUser::SignedOut;
    const auto domain = field(WTSDomainName);
    if (domain.empty())
        return ConsoleUser::Unknown;
    alignas(DWORD) BYTE value[SECURITY_MAX_SID_SIZE]{};
    wchar_t name[256]{};
    DWORD size = sizeof(value), length = ARRAYSIZE(name);
    SID_NAME_USE use;
    if (!LookupAccountNameW(nullptr, (domain + L"\\" + user).c_str(), value, &size,
                            name, &length, &use) || use != SidTypeUser)
        return ConsoleUser::Unknown;
    return installedOwner(sid(value)) ? ConsoleUser::Owner : ConsoleUser::Other;
}
void endByUser(uint64_t id) {
    for (auto &entry : disconnects) {
        unsigned empty = 0;
        if (entry.compare_exchange_strong(empty, unsigned(id)) || empty == id)
            return;
    }
    dismissed = true;
}

int handleRequest(const Request &r, BYTE *out, bool &encoding) {
    if (!win_available())
        return dismissed ? -2 : -1;
    switch (r[0]) {
    case InteractiveSession:
        if (r[1] == 1) {
            // Extended response, never confuse an older agent's four-byte
            // desktop answer with a Winlogon admission.
            const auto lock = sessionLock(consoleId);
            const auto user = consoleUser();
            DWORD state[2] = {consoleId, 0};
            if (user == ConsoleUser::Other)
                state[1] = 3;
            else if (!_wcsicmp(selected.c_str(), L"Winlogon") && user == ConsoleUser::SignedOut)
                state[1] = 1;
            else if (user == ConsoleUser::Owner && lock != SessionLock::Unknown) {
                // The owner's lock screen can be on Default before Windows
                // switches to the credential prompt on Winlogon.
                if (!_wcsicmp(selected.c_str(), L"Default"))
                    state[1] = lock == SessionLock::Locked ? 4 : 2;
                else if (!_wcsicmp(selected.c_str(), L"Winlogon") && lock == SessionLock::Locked)
                    state[1] = 5;
            }
            memcpy(out, state, sizeof(state));
            return sizeof(state);
        }
        if (_wcsicmp(selected.c_str(), L"Default") || sessionLock(consoleId) != SessionLock::Unlocked ||
            consoleUser() != ConsoleUser::Owner)
            return 0;
        memcpy(out, &consoleId, sizeof(consoleId));
        return sizeof(consoleId);
    case Monitors: {
        int count = win_monitors(reinterpret_cast<int(*)[5]>(out), 16);
        return count > 0 && count <= 16 ? count * 20 : -1;
    }
    case Cursor: {
        if (r[1] == 1) {
            unsigned long long previous;
            memcpy(&previous, &r[2], sizeof(previous));
            return cursor_capture::sample(out, previous);
        }
        int xy[2] = {};
        if (!win_cursor(&xy[0], &xy[1]))
            return 0;
        memcpy(out, xy, sizeof(xy));
        return sizeof(xy);
    }
    case Input:
        if (!validInput(r))
            return -1;
        if (!win_inject(r[1], static_cast<unsigned short>(r[2]), r[3] != 0, r[4], r[5]))
            return win_available() ? InputRejected : -1;
        if (r[1] == 1)
            downKeys[r[2]] = r[3] != 0;
        if (r[1] == 2)
            downButtons[r[2]] = r[3] != 0;
        return 0;
    case StartVideo:
        if (encoding || !validVideo(r))
            return -1;
        encoding = win_video_start(&r[1], r[7], r[8],
                                   r[9] > 0 && !_wcsicmp(selected.c_str(), L"Default") &&
                                       sessionLock(consoleId) == SessionLock::Unlocked &&
                                       consoleUser() == ConsoleUser::Owner);
        return encoding ? 0 : -1;
    case Frame:
        if (!encoding || (r[1] && (r[1] < 25 || r[1] > 100)) || (r[2] != 0 && r[2] != 1))
            return -1;
        win_video_adjust(r[1], r[2] != 0);
        return win_frame(out, MaxVideo);
    case FrameTimes: {
        if (!encoding)
            return 0;
        unsigned times[8]{};
        win_frame_times(times);
        // An older reader has room for exactly the first three words.
        const int size = r[1] == 1 ? int(sizeof(times)) : 12;
        memcpy(out, times, size);
        return size;
    }
    case EndVideo:
        win_video_stop();
        encoding = false;
        return 0;
    case AddPeer: {
        if (r[1] <= 0 || !r[2] || std::find(members.begin(), members.end(), unsigned(r[1])) != members.end())
            return -1;
        auto slot = std::find(members.begin(), members.end(), 0u);
        if (slot == members.end() || !win_bar(r[1], r[2], endByUser, false))
            return -1;
        *slot = r[1];
        return 0;
    }
    case Connected:
    case RemovePeer: {
        auto slot = std::find(members.begin(), members.end(), unsigned(r[1]));
        if (r[1] <= 0 || slot == members.end())
            return -1;
        win_bar_update(r[1], r[0] == Connected);
        if (r[0] == RemovePeer)
            *slot = 0;
        return 0;
    }
    case PollDisconnect:
        for (auto &entry : disconnects) {
            unsigned id = entry.exchange(0);
            if (id) {
                memcpy(out, &id, sizeof(id));
                return sizeof(id);
            }
        }
        // Only new callers opt in. Peer IDs are positive, so zero is a
        // layout hint, never a manual disconnect. Coalesce broadcasts.
        if (r[1] == 1) {
            static unsigned reported = 0;
            const unsigned current = win_layout_generation();
            if (current != reported) {
                reported = current;
                const unsigned hint = 0;
                memcpy(out, &hint, sizeof(hint));
                return sizeof(hint);
            }
        }
        return 0;
    default:
        return -1;
    }
}

int agent() {
    if (currentUser() != L"S-1-5-18" || !ProcessIdToSessionId(GetCurrentProcessId(), &consoleId) ||
        !activeSession())
        return 1;
    const auto sid = serviceSid();
    if (sid.empty())
        return 1;
    auto sd = security(L"D:P(A;;GA;;;SY)(A;;0x00120083;;;" + sid + L")");
    if (!sd)
        return 1;
    SECURITY_ATTRIBUTES sa{sizeof(sa), sd.get(), FALSE};
    Handle pipe(
        CreateNamedPipeW(Channel, PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
                         PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS, 1,
                         65536, 4096, 100, &sa));
    const DWORD ready = GetCurrentProcessId();
    if (pipe.get() == INVALID_HANDLE_VALUE) {
        reportAgentFailure(L"create_pipe", GetLastError(), consoleId);
        return 1;
    }
    const auto published =
        RegSetKeyValueW(HKEY_LOCAL_MACHINE, Root, L"ReadyPid", REG_DWORD, &ready, sizeof(ready));
    if (published != ERROR_SUCCESS) {
        reportAgentFailure(L"publish_ready", published, consoleId);
        return 1;
    }
    if (!ConnectNamedPipe(pipe.get(), nullptr) && GetLastError() != ERROR_PIPE_CONNECTED) {
        reportAgentFailure(L"connect_pipe", GetLastError(), consoleId);
        return 1;
    }
    DWORD peer = 0;
    auto network = machine::open(Access, SERVICE_QUERY_STATUS);
    if (!GetNamedPipeClientProcessId(pipe.get(), &peer) || !peer || peer != pid(network.get()))
        return 1;
    Request request{};
    if (!machine::read(pipe.get(), request.data(), sizeof(request)) || request[0] != Begin ||
        !request[1] || !bindConsoleThread())
        return 1;
    const unsigned features = unsigned(request[2]) & TimingFeature;
    int length = features ? int(sizeof(features)) : 0;
    if (!machine::write(pipe.get(), &length, sizeof(length)) ||
        (length && !machine::write(pipe.get(), &features, sizeof(features))))
        return 1;
    std::vector<BYTE> buffer(MaxVideo);
    bool encoding[17]{};
    while (machine::read(pipe.get(), request.data(), sizeof(request))) {
        int view = request[9];
        if (view < 0 || view >= int(ARRAYSIZE(encoding)))
            break;
        selectVideo(view);
        length = handleRequest(request, buffer.data(), encoding[view]);
        if (!defaultDesktop())
            length = dismissed ? -2 : -1;
        if (length > int(MaxVideo) || !machine::write(pipe.get(), &length, sizeof(length)))
            break;
        if (request[0] == Input && length == InputRejected)
            continue;
        if (length < 0) {
            if (length == -2)
                FlushFileBuffers(pipe.get());
            break;
        }
        if (!machine::write(pipe.get(), buffer.data(), length))
            break;
    }
    releaseInput();
    for (int view = 0; view < int(ARRAYSIZE(encoding)); ++view)
        if (encoding[view]) {
            selectVideo(view);
            win_video_stop();
        }
    return 0;
}
} // namespace
static bool bindIndicatorThread() { return consoleDesktop(DesktopUse::Indicator); }
