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
const std::wstring prefix = L"\"" + imageDir() + Program + L"\" --service owner ";
std::wstring line;
std::map<std::wstring, BYTE> files;
bool desktop, network;
int failure, waits;
SC_HANDLE desk() { return reinterpret_cast<SC_HANDLE>(&desktop); }
SC_HANDLE access() { return reinterpret_cast<SC_HANDLE>(&network); }
namespace machine {
struct MockService {
    SC_HANDLE h;
    SC_HANDLE get() const { return h; }
    explicit operator bool() const { return true; }
};
MockService open(PCWSTR name, DWORD) { return {name == Access ? access() : desk()}; }
} // namespace machine
std::wstring currentUser() { return L"owner"; }
std::wstring command(SC_HANDLE h) {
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
    const bool wrongOwner = (failure == 7 && line == prefix + newHash) || (failure == 8 && waits >= 2 && line == prefix + newHash);
    table->table[0].dwOwningPid = wrongOwner ? 43 : 42;
    return NO_ERROR;
}
HANDLE OpenEventW(DWORD, BOOL, PCWSTR) { return CreateEventW(nullptr, TRUE, FALSE, nullptr); }
HANDLE CreateMutexW(void *, BOOL, PCWSTR) { return ::CreateMutexW(nullptr, FALSE, nullptr); }
DWORD WaitForMultipleObjects(DWORD, HANDLE *, BOOL, DWORD) {
    ++waits;
    return (failure == 1 && waits == 1) || (failure == 4 && waits == 2) ? WAIT_TIMEOUT : WAIT_OBJECT_0 + 1;
}
bool payload(const std::wstring &path, std::vector<BYTE> &data, DWORD) {
    data = {static_cast<BYTE>(path == imageDir() + Worker ? 1 : 2)};
    return true;
}
bool digestOk(const std::vector<BYTE> &data, const std::wstring &hash) {
    return data[0] == 1 ? hash == oldHash : hash == newHash || hash == DllHash;
}
bool stage(const std::wstring &path, const std::vector<BYTE> &data) {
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
    constexpr int expected[] = {0, 6, 21, 25, 27, 22, 24, 26, 28};
    for (failure = 0; failure < int(std::size(expected)); ++failure) {
        desktop = network = true;
        line = prefix + oldHash;
        waits = 0;
        for (auto path : {Program, Worker, Library})
            files[imageDir() + path] = 1;
        assert(upgrade(newHash, newHash, token) == 6 && waits == 0);
        const int code = upgrade(oldHash, newHash, token);
        assert(code == expected[failure]);
        assert(desktop && network && files.size() == 3);
        assert(line == prefix + (failure ? oldHash : newHash));
        for (auto path : {Program, Worker, Library})
            assert(files.at(imageDir() + path) == (failure ? 1 : 2));
    }
}
} // namespace upgradeTest
