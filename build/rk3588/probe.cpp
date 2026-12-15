// Verify the target ABI and linker inputs without opening hardware devices.
#include <rk_mpi.h>
#include <im2d.h>
#include <xf86drm.h>
#include <cstdio>

#ifndef __aarch64__
#error "Expected a Linux ARM64 target"
#endif

int main() {
    // Force real relocations, but never call the driver entry points.
    auto volatile mpp = &mpp_create;
    auto volatile rga = &querystring;
    auto volatile drm = &drmGetVersion;
    if (!mpp || !rga || !drm) return 1;
    std::puts("ARM64: MPP, RGA and DRM symbols resolved");
    return 0;
}
