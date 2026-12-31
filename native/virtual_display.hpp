#pragma once
// Optional virtual-display-rs v0.3.1 transport. Only Add/Remove on reserved
// connectors 7..9. No driver installation, arbitrary pipes or RemoveAll.
#include "session_service.hpp"
#include <algorithm>
#include <mutex>
#include <string>
#include <vector>

namespace virtual_display {
using machine::Handle;
constexpr int count = 3;
constexpr int firstId = 7;
constexpr wchar_t pipeName[] = L"\\\\.\\pipe\\virtualdisplaydriver";
constexpr wchar_t ownership[] = L"Software\\MiniRemote\\VirtualMonitors";
enum Op { Probe, Add, Remove, Keep, Auto, Resize, Cleanup };

struct Mode {
    int w, h, hz;
    bool operator==(const Mode &) const = default;
    bool valid() const {
        return w >= 800 && w <= 3840 && h >= 600 && h <= 2160 && !((w | h) & 1) &&
               (hz == 30 || (hz == 60 && !(w == 3840 && h == 2160)));
    }
};
struct Owner {
    DWORD pid, token, keep;
    wchar_t instance[256];
};
struct Monitor {
    std::wstring instance, device;
    int x{}, y{};
    Mode mode{};
    Owner owner{};
    bool present() const { return !instance.empty(); }
    bool owned() const { return present() && owner.token && mode.valid(); }
};
using Inventory = std::array<Monitor, count>;

inline bool validRequest(const int *r) {
    if (r[0] != machine::VirtualOutput || r[1] < Probe || r[1] > Cleanup || r[2] < 0 || r[2] > count ||
        r[7] || r[8] || r[9])
        return false;
    if (r[1] == Resize ? !Mode{r[4], r[5], r[6]}.valid() : (r[4] || r[5] || r[6]))
        return false;
    if (r[1] == Probe || r[1] == Add || r[1] == Cleanup)
        return !r[3] && (r[1] == Probe || !r[2]);
    return r[2] && r[3];
}

inline std::string message(int i, const Mode *mode) {
    if (i < 0 || i >= count || (mode && !mode->valid()))
        return {};
    std::string id = std::to_string(firstId + i);
    if (!mode)
        return "{\"Remove\":[" + id + "]}";
    std::string result = "{\"Add\":[{\"id\":" + id + ",\"modes\":[";
    const Mode modes[]{*mode,           {1920, 1080, 60}, {1920, 1080, 30}, {1280, 720, 60},
                       {1280, 720, 30}, {2560, 1440, 60}, {2560, 1440, 30}, {3840, 2160, 30}};
    for (const auto &m : modes) {
        if (&m != modes && m == *mode)
            continue;
        if (&m != modes)
            result += ',';
        result += "{\"width\":" + std::to_string(m.w) + ",\"height\":" + std::to_string(m.h) +
                  ",\"refresh_rate\":" + std::to_string(m.hz) + "}";
    }
    return result + "]}]}";
}

inline bool ownerRecord(int i, Owner &data, bool save) {
    const auto key = std::to_wstring(firstId + i);
    if (!save) {
        DWORD bytes = sizeof(data);
        return RegGetValueW(HKEY_CURRENT_USER, ownership, key.c_str(), RRF_RT_REG_BINARY, nullptr, &data,
                            &bytes) == ERROR_SUCCESS &&
               bytes == sizeof(data) && !data.instance[ARRAYSIZE(data.instance) - 1];
    }
    HKEY h{};
    if (RegCreateKeyExW(HKEY_CURRENT_USER, ownership, 0, nullptr, REG_OPTION_VOLATILE, KEY_SET_VALUE,
                        nullptr, &h, nullptr) != ERROR_SUCCESS)
        return false;
    auto result = data.token ? RegSetValueExW(h, key.c_str(), 0, REG_BINARY,
                                              reinterpret_cast<BYTE *>(&data), sizeof(data))
                             : RegDeleteValueW(h, key.c_str());
    RegCloseKey(h);
    return result == ERROR_SUCCESS;
}

// The driver encodes its connector number as the EDID serial. Never pick a
// display by its screen index, friendly name, resolution or arrival order.
inline int connector(const std::wstring &path) {
    constexpr wchar_t prefix[] = L"\\\\?\\DISPLAY#CHY0000#";
    if (_wcsnicmp(path.c_str(), prefix, ARRAYSIZE(prefix) - 1))
        return -1;
    auto end = path.find(L'#', ARRAYSIZE(prefix) - 1);
    if (end == std::wstring::npos)
        return -1;
    auto node = path.substr(4, end - 4);
    std::replace(node.begin(), node.end(), L'#', L'\\');
    auto key = L"SYSTEM\\CurrentControlSet\\Enum\\" + node + L"\\Device Parameters";
    BYTE edid[1024]{};
    DWORD bytes = sizeof(edid);
    if (RegGetValueW(HKEY_LOCAL_MACHINE, key.c_str(), L"EDID", RRF_RT_REG_BINARY, nullptr, edid,
                     &bytes) ||
        bytes < 128 || edid[8] != 0x0d || edid[9] != 0x19 || edid[13] || edid[14] || edid[15])
        return -1;
    return edid[12];
}

struct Driver {
    DWORD pid{};
    Handle open() {
        WaitNamedPipeW(pipeName, 120);
        Handle pipe(CreateFileW(pipeName, GENERIC_WRITE, 0, nullptr, OPEN_EXISTING,
                                FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_ANONYMOUS,
                                nullptr));
        ULONG server{}, session{};
        if (pipe.get() == INVALID_HANDLE_VALUE || !GetNamedPipeServerProcessId(pipe.get(), &server) ||
            !GetNamedPipeServerSessionId(pipe.get(), &session) || session || (pid && pid != server))
            return {};
        // This also runs from the restricted console agent. Refuse a user
        // process that happens to have claimed the driver pipe name.
        Handle process(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, FALSE, server));
        wchar_t path[MAX_PATH]{}, dir[MAX_PATH]{};
        DWORD n = ARRAYSIZE(path);
        if (!process || !GetSystemDirectoryW(dir, ARRAYSIZE(dir)) ||
            !QueryFullProcessImageNameW(process.get(), 0, path, &n) ||
            _wcsicmp(path, (std::wstring(dir) + L"\\WUDFHost.exe").c_str()))
            return {};
        pid = server;
        return pipe;
    }
    bool send(int i, const Mode *mode) {
        auto data = message(i, mode);
        if (data.empty())
            return false;
        auto pipe = open();
        Handle done(CreateEventW(nullptr, TRUE, FALSE, nullptr));
        if (!pipe || !done)
            return false;
        OVERLAPPED job{};
        job.hEvent = done.get();
        DWORD written{};
        if (!WriteFile(pipe.get(), data.data(), DWORD(data.size()), &written, &job)) {
            if (GetLastError() != ERROR_IO_PENDING)
                return false;
            if (WaitForSingleObject(done.get(), 250) != WAIT_OBJECT_0)
                CancelIoEx(pipe.get(), &job);
            if (!GetOverlappedResult(pipe.get(), &job, &written, TRUE))
                return false;
        }
        return written == data.size();
    }
    bool scan(Inventory &items) const {
        items = {};
        DISPLAY_DEVICEW adapter{};
        adapter.cb = sizeof(adapter);
        for (DWORD a = 0; EnumDisplayDevicesW(nullptr, a, &adapter, 0); ++a) {
            if (_wcsicmp(adapter.DeviceID, L"Root\\VirtualDisplayDriver") &&
                _wcsicmp(adapter.DeviceString, L"Virtual Display"))
                continue;
            DISPLAY_DEVICEW panel{};
            panel.cb = sizeof(panel);
            for (DWORD m = 0;
                 EnumDisplayDevicesW(adapter.DeviceName, m, &panel, EDD_GET_DEVICE_INTERFACE_NAME); ++m) {
                const int serial = connector(panel.DeviceID);
                if (serial < 0)
                    return false;
                const int i = serial - firstId;
                if (i < 0 || i >= count)
                    continue;
                auto &item = items[i];
                if (item.present())
                    return false;
                item.instance = panel.DeviceID;
                item.device = adapter.DeviceName;
                Owner data{};
                if (ownerRecord(i, data, false) && data.pid == pid && item.instance == data.instance)
                    item.owner = data;
                DEVMODEW mode{};
                mode.dmSize = sizeof(mode);
                if ((adapter.StateFlags & DISPLAY_DEVICE_ATTACHED_TO_DESKTOP) &&
                    EnumDisplaySettingsExW(adapter.DeviceName, ENUM_CURRENT_SETTINGS, &mode, 0)) {
                    item.x = mode.dmPosition.x;
                    item.y = mode.dmPosition.y;
                    item.mode = {int(mode.dmPelsWidth), int(mode.dmPelsHeight),
                                 int(mode.dmDisplayFrequency)};
                }
            }
        }
        return true;
    }
    bool wait(int i, bool present, Monitor &item) const {
        for (int k = 0; k < 45; ++k) {
            Sleep(20);
            Inventory items;
            if (scan(items) && items[i].present() == present && (!present || items[i].mode.valid())) {
                item = items[i];
                return true;
            }
        }
        return false;
    }
    bool save(int i, const Monitor &item, DWORD token, bool keep) const {
        Owner owner{pid, token, DWORD(keep), {}};
        if (item.instance.size() >= ARRAYSIZE(owner.instance))
            return false;
        wcscpy_s(owner.instance, item.instance.c_str());
        return ownerRecord(i, owner, true);
    }
    bool erase(int i, const Monitor &item) {
        Inventory current;
        if (!scan(current) || !current[i].owned() || current[i].owner.token != item.owner.token ||
            current[i].instance != item.instance || !send(i, nullptr))
            return false;
        Monitor missing;
        if (!wait(i, false, missing))
            return false;
        Owner clear{};
        ownerRecord(i, clear, true);
        return true;
    }
    bool change(int i, const Monitor &item, Mode mode) {
        DEVMODEW dm{};
        dm.dmSize = sizeof(dm);
        dm.dmFields = DM_PELSWIDTH | DM_PELSHEIGHT | DM_DISPLAYFREQUENCY;
        dm.dmPelsWidth = mode.w;
        dm.dmPelsHeight = mode.h;
        dm.dmDisplayFrequency = mode.hz;
        auto device = item.device.c_str();
        if (ChangeDisplaySettingsExW(device, &dm, nullptr, CDS_TEST, nullptr) != DISP_CHANGE_SUCCESSFUL ||
            ChangeDisplaySettingsExW(device, &dm, nullptr, 0, nullptr) != DISP_CHANGE_SUCCESSFUL)
            return false;
        Monitor actual;
        return wait(i, true, actual) && actual.instance == item.instance && actual.mode == mode;
    }
    bool create(int i, Mode mode, DWORD token, bool keep) {
        Inventory current;
        if (!scan(current) || current[i].present() || !send(i, &mode))
            return false;
        Monitor item;
        if (!wait(i, true, item))
            return false;
        if (!save(i, item, token, keep)) {
            if (scan(current) && current[i].instance == item.instance)
                send(i, nullptr);
            return false;
        }
        item.owner.token = token;
        if (item.mode == mode || change(i, item, mode))
            return true;
        erase(i, item);
        return false;
    }
    bool resize(int i, const Monitor &item, Mode mode) {
        if (change(i, item, mode))
            return true;
        // The v0.3.1 driver receives custom timings at monitor arrival.
        if (!erase(i, item))
            return false;
        if (create(i, mode, item.owner.token, item.owner.keep != 0))
            return true;
        create(i, item.mode, item.owner.token, item.owner.keep != 0);
        return false;
    }
};

template <class Backend> inline int execute(Backend &driver, const int *r, int *out, int active) {
    if (!validRequest(r) || active < 0 || active > 16)
        return 0;
    Inventory monitors;
    if (!driver.scan(monitors))
        return 0;
    int available = -1, mask = 0, chosen = -1;
    for (int i = 0; i < count; ++i) {
        const auto &m = monitors[i];
        if (!m.present() && available < 0 && active < 16)
            available = i;
        if (m.owned()) {
            mask |= 1 << i;
            if (chosen < 0 || r[2] == i + 1)
                chosen = i;
        }
    }
    constexpr int bytes = 10 * sizeof(int);
    if (r[1] == Cleanup) {
        for (int i = count - 1; i >= 0; --i)
            if (monitors[i].owned() && !monitors[i].owner.keep)
                driver.erase(i, monitors[i]);
        return bytes;
    }
    if (r[1] == Add) {
        GUID guid{};
        if (available < 0 || FAILED(CoCreateGuid(&guid)) ||
            !driver.create(available, Mode{1920, 1080, 60}, guid.Data1 | 1u, false))
            return 0;
        out[0] = available + 1;
        return bytes;
    }
    if (r[1] == Probe) {
        out[1] = mask;
        out[2] = available >= 0;
        if (chosen >= 0) {
            const auto &m = monitors[chosen];
            out[0] = chosen + 1;
            out[3] = int(m.owner.keep);
            out[4] = int(m.owner.token);
            out[5] = m.x;
            out[6] = m.y;
            out[7] = m.mode.w;
            out[8] = m.mode.h;
            out[9] = m.mode.hz;
        }
        return bytes;
    }
    int i = r[2] - 1;
    const auto &item = monitors[i];
    if (!item.owned() || item.owner.token != DWORD(r[3]))
        return 0;
    bool ok = false;
    if (r[1] == Remove)
        ok = driver.erase(i, item);
    else if (r[1] == Keep || r[1] == Auto)
        ok = driver.save(i, item, item.owner.token, r[1] == Keep);
    else if (r[1] == Resize)
        ok = driver.resize(i, item, Mode{r[4], r[5], r[6]});
    return ok ? bytes : 0;
}
} // namespace virtual_display
