// No display, registry, driver or desktop mutations. Exercise the production
// command handler against a synthetic driver, including third-party outputs.
#define NOMINMAX
#include <windows.h>
#include <cassert>
#include <cstdio>
#include "../native/virtual_display.hpp"
namespace vd = virtual_display;

struct Driver {
    vd::Inventory slots{};
    bool scan(vd::Inventory &items) {
        items = slots;
        return true;
    }
    bool create(int i, vd::Mode mode, DWORD token, bool keep) {
        assert(!slots[i].present());
        slots[i].instance = L"temporary";
        slots[i].mode = mode;
        slots[i].owner.token = token;
        slots[i].owner.keep = keep;
        return true;
    }
    bool save(int i, const vd::Monitor &, DWORD token, bool keep) {
        assert(slots[i].owner.token == token);
        slots[i].owner.keep = keep;
        return true;
    }
    bool erase(int i, const vd::Monitor &m) {
        assert(m.owned() && m.instance != L"foreign");
        slots[i] = {};
        return true;
    }
    bool resize(int i, const vd::Monitor &, vd::Mode mode) {
        assert(mode.valid());
        slots[i].mode = mode;
        return true;
    }
};

int main() {
    Driver driver;
    int out[10]{};
    auto invoke = [&](int op, int slot = 0, int token = 0, int width = 0, int height = 0, int hz = 0,
                      int active = 1) {
        int r[]{machine::VirtualOutput, op, slot, token, width, height, hz, 0, 0, 0};
        std::fill_n(out, 10, 0);
        return vd::execute(driver, r, out, active);
    };
    assert(vd::message(0, nullptr) == R"({"Remove":[7]})");
    assert(vd::message(3, nullptr).empty());
    vd::Mode mode{2304, 1440, 60};
    auto data = vd::message(2, &mode);
    assert(
        data.starts_with(R"({"Add":[{"id":9,"modes":[{"width":2304,"height":1440,"refresh_rate":60})"));
    assert(data.ends_with("]}]}") && data.size() < 4096);
    assert(!invoke(vd::Add, 0, 0, 0, 0, 0, 16));
    assert(!invoke(vd::Add, 1));
    assert(!invoke(999));
    assert(invoke(vd::Probe) == 40 && !out[1] && out[2]);
    for (int i = 1; i <= 3; ++i)
        assert(invoke(vd::Add) == 40 && out[0] == i);
    assert(invoke(vd::Probe, 2) == 40 && out[0] == 2 && out[1] == 7 && !out[2]);
    int token = out[4];
    assert(!invoke(vd::Add));
    assert(!invoke(vd::Remove, 4, token));
    assert(!invoke(vd::Remove, 2, token ^ 2));
    assert(!invoke(vd::Resize, 2, token, 3840, 2160, 60));
    assert(!invoke(vd::Resize, 2, token, 1279, 720, 30));
    assert(invoke(vd::Resize, 2, token, 2304, 1440, 60) == 40);
    assert(invoke(vd::Keep, 2, token) == 40);
    assert(invoke(vd::Cleanup) == 40);
    assert(invoke(vd::Probe) == 40 && out[0] == 2 && out[1] == 2 && out[2] && out[3] && out[7] == 2304);
    assert(invoke(vd::Remove, 2, token) == 40);
    driver.slots[0].instance = L"foreign";
    assert(invoke(vd::Add) == 40 && out[0] == 2);
    assert(!invoke(vd::Remove, 2, token));
    assert(invoke(vd::Cleanup) == 40 && driver.slots[0].present());
    puts("Windows virtual monitor commands, per-screen ownership, bounds and cleanup passed");
}
