// Exercise the production rollback algorithm in memory. No machine services,
// registry, installed files, or cross-process synchronization objects are used.
#include <iphlpapi.h>
#include <map>
#pragma comment(lib, "ws2_32.lib")
namespace upgradeTest {
using ::machine::Access;
using ::machine::Handle;
using ::machine::Library;
using ::machine::Program;
using ::machine::Service;
using ::machine::Worker;
using configTest::imageDir;
using configTest::self;
const std::wstring oldHash(64, L'a'), newHash(64, L'b'), token(32, L'c'), DllHash(64, L'd');
const std::wstring otherApp(64, L'e');
const std::wstring prefix = L"\"" + imageDir() + Program + L"\" --service owner ";
std::wstring line;
std::map<std::wstring, BYTE> files;
bool desktop, network;
int failure, waits, retries, stops;
enum class Probe {
    Normal, Missing, WrongPath, Starting, WrongListener, Cancel, LostAtGo, Unreadable, OldFile, Stage,
    Newer, SameVersion, UnknownVersion, ChangedRegistration, ChangedWorker, AlreadyCurrent
};
Probe probe;
SC_HANDLE desk() { return reinterpret_cast<SC_HANDLE>(&desktop); }
SC_HANDLE access() { return reinterpret_cast<SC_HANDLE>(&network); }
namespace machine {
struct MockService {
    SC_HANDLE h;
    SC_HANDLE get() const { return h; }
    explicit operator bool() const { return h != nullptr; }
};
MockService open(PCWSTR name, DWORD) {
    if (probe == Probe::Missing && name == Access)
        return {nullptr};
    return {name == Access ? access() : desk()};
}
} // namespace machine
std::wstring currentUser() { return L"owner"; }
bool prepareNetworkMigration() { return true; }
std::wstring command(SC_HANDLE h) {
    if (probe == Probe::ChangedRegistration && h == desk() && waits == 1)
        return prefix + newHash;
    if (probe == Probe::WrongPath && h == access())
        return L"\"C:\\other.exe\" --access-service";
    return h == desk() ? line : L"\"" + imageDir() + Worker + L"\" --access-service";
}
BOOL change(SC_HANDLE h, DWORD, DWORD, DWORD, PCWSTR cmd, ...) {
    assert(h == desk());
    if (failure == 5 && prefix + newHash == cmd)
        return FALSE;
    line = cmd;
    return TRUE;
}
DWORD pid(SC_HANDLE h) { return (h == desk() ? desktop : network) ? 42 : 0; }
bool start(SC_HANDLE h) {
    if (h == access() && line == prefix + newHash && failure == 3)
        return false;
    (h == access() ? network : desktop) = true;
    return true;
}
bool stopService(SC_HANDLE h) {
    assert(h == access() || !network);
    ++stops;
    (h == access() ? network : desktop) = false;
    return true;
}
bool desktopReady() { return desktop && !(failure == 6 && line == prefix + newHash); }
DWORD tableForTest(void *buf, DWORD *size, BOOL, ULONG, TCP_TABLE_CLASS, ULONG) {
    *size = sizeof(MIB_TCPTABLE_OWNER_PID);
    if (!buf)
        return ERROR_INSUFFICIENT_BUFFER;
    auto table = static_cast<PMIB_TCPTABLE_OWNER_PID>(buf);
    table->dwNumEntries = 1;
    table->table[0].dwLocalPort = htons(47321);
    // A different process on the expected port is not a healthy service.
    const bool wrongOwner = (failure == 7 && line == prefix + newHash) ||
                            (failure == 8 && waits >= 2 && line == prefix + newHash) ||
                            probe == Probe::WrongListener || (probe == Probe::Starting && retries < 5) ||
                            (probe == Probe::LostAtGo && waits == 1);
    table->table[0].dwOwningPid = wrongOwner ? 43 : 42;
    return NO_ERROR;
}
HANDLE OpenEventW(DWORD, BOOL, PCWSTR) { return CreateEventW(nullptr, TRUE, FALSE, nullptr); }
HANDLE CreateMutexW(void *, BOOL, PCWSTR) { return ::CreateMutexW(nullptr, FALSE, nullptr); }
DWORD WaitForSingleObject(HANDLE, DWORD ms) {
    ++retries;
    assert(ms == 100 && retries <= 50);
    if (probe == Probe::Starting && retries == 2)
        network = true;
    return probe == Probe::Cancel ? WAIT_OBJECT_0 : WAIT_TIMEOUT;
}
DWORD WaitForMultipleObjects(DWORD, HANDLE *, BOOL, DWORD) {
    ++waits;
    return (failure == 1 && waits == 1) || (failure == 4 && waits == 2) ? WAIT_TIMEOUT : WAIT_OBJECT_0 + 1;
}
ULONGLONG productVersion(const std::wstring &path) {
    if (path != imageDir() + Worker) {
        assert(path == L"C:\\staging\\mini-remote.exe");
        return 30;
    }
    if (probe == Probe::UnknownVersion)
        return 0;
    return probe == Probe::Newer ? 31 : probe == Probe::SameVersion ? 30 : 29;
}
bool payload(const std::wstring &path, std::vector<BYTE> &data, DWORD) {
    if (probe == Probe::Unreadable && path == imageDir() + Worker)
        return false;
    const bool installed = path == imageDir() + Worker && probe != Probe::OldFile &&
                           probe != Probe::AlreadyCurrent && !(probe == Probe::ChangedWorker && waits);
    data = {static_cast<BYTE>(installed ? 1 : 2)};
    return true;
}
bool digestOk(const std::vector<BYTE> &data, const std::wstring &hash) {
    return data[0] == 1 ? hash == oldHash : hash == newHash || hash == DllHash;
}
bool stage(const std::wstring &path, const std::vector<BYTE> &data) {
    if (probe == Probe::Stage && path.starts_with(imageDir() + Worker))
        return false;
    return files.emplace(path, data[0]).second;
}
DWORD GetFileAttributesW(PCWSTR) { return FILE_ATTRIBUTE_NORMAL; }
BOOL DeleteFileW(PCWSTR name) { return files.erase(name) != 0; }
BOOL MoveFileExW(PCWSTR from, PCWSTR to, DWORD) {
    if (!files.contains(from))
        return FALSE;
    files[to] = files.at(from);
    files.erase(from);
    return TRUE;
}
BOOL MoveFileW(PCWSTR from, PCWSTR to) {
    if (failure == 2 && std::wstring(from).ends_with(L".new") && to == imageDir() + Worker)
        return FALSE;
    return !files.contains(to) && MoveFileExW(from, to, 0);
}
#define GetExtendedTcpTable tableForTest
#define ChangeServiceConfigW change
#define Sleep(ms) ((void)(ms))
#include "../native/session_upgrade.inc"
#undef Sleep
#undef ChangeServiceConfigW
#undef GetExtendedTcpTable
void test() {
    for (auto path : {Program, Worker, Library})
        files[imageDir() + path] = 1;
    const auto original = files;
    const auto reject = [&](Probe condition, int expected, int delay, bool running = true) {
        probe = condition;
        desktop = true;
        network = running;
        waits = retries = stops = 0;
        const auto before = line;
        assert(upgrade(otherApp, newHash, token) == expected);
        const bool prepared = condition == Probe::LostAtGo || condition == Probe::ChangedRegistration ||
                              condition == Probe::ChangedWorker;
        assert(waits == (prepared ? 1 : 0) && retries == delay);
        assert(!stops && files == original && line == before && desktop && network == running);
    };
    line = prefix + newHash;
    reject(Probe::Normal, 33, 0);
    line = prefix + oldHash + L" --extra";
    reject(Probe::Normal, 33, 0);
    line = prefix + std::wstring(64, L'z');
    reject(Probe::Normal, 33, 0);
    line = L"\"" + imageDir() + Program + L"\" --service another " + oldHash;
    reject(Probe::Normal, 37, 0);
    line = prefix + oldHash;
    reject(Probe::Missing, 31, 0);
    reject(Probe::WrongPath, 32, 0);
    reject(Probe::Normal, 34, 50, false);
    reject(Probe::WrongListener, 35, 50);
    reject(Probe::Cancel, 6, 1, false);
    reject(Probe::LostAtGo, 35, 0);
    reject(Probe::Unreadable, 31, 0);
    reject(Probe::OldFile, 33, 0);
    reject(Probe::Stage, 36, 0);
    reject(Probe::Newer, 39, 0);
    reject(Probe::UnknownVersion, 38, 0);
    reject(Probe::ChangedRegistration, 33, 0);
    reject(Probe::ChangedWorker, 33, 0);
    probe = Probe::Starting;
    network = false;
    waits = retries = 0;
    assert(upgrade(oldHash, newHash, token) == 0 && retries == 5 && waits == 2);
    assert(desktop && network && line == prefix + newHash);
    for (auto scenario : {Probe::SameVersion, Probe::AlreadyCurrent}) {
        probe = scenario;
        files = original;
        line = prefix + (scenario == Probe::AlreadyCurrent ? newHash : oldHash);
        waits = 0;
        assert(upgrade(otherApp, newHash, token) == 0 && waits == 2);
        assert(desktop && network && line == prefix + newHash);
    }
    probe = Probe::Normal;
    constexpr int expected[] = {0, 6, 21, 25, 27, 22, 24, 26, 28};
    // Upgrade and recovery must work for a matched app, a different old app
    // and a same-version Setup repair where the user copy is already current.
    for (const auto &app : {oldHash, otherApp, newHash}) {
        for (failure = 0; failure < int(std::size(expected)); ++failure) {
            desktop = network = true;
            line = prefix + oldHash;
            waits = 0;
            files = original;
            const int code = upgrade(app, newHash, token);
            assert(code == expected[failure]);
            assert(desktop && network && files.size() == 3);
            assert(line == prefix + (failure ? oldHash : newHash));
            for (auto path : {Program, Worker, Library})
                assert(files.at(imageDir() + path) == (failure ? 1 : 2));
        }
    }
    puts("Upgrade: independent service baseline, downgrade refusal, recheck and rollback passed");
}
} // namespace upgradeTest
