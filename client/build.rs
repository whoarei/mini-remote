fn main() {
    let lib = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../.cache/libdatachannel-v0.25.0-windows-x64");
    cc::Build::new()
        .cpp(true)
        .flag("/std:c++20")
        .flag("/utf-8")
        .include(lib.join("include"))
        .files([
            "../native/transport.cpp",
            "../native/viewer.cpp",
            "../native/windows_host.cpp",
            "../native/windows_audio.cpp",
        ])
        .compile("mininative");
    println!(
        "cargo:rustc-link-search=native={}",
        lib.join("lib").display()
    );
    for name in [
        "datachannel",
        "mf",
        "mfplat",
        "mfuuid",
        "wmcodecdspuuid",
        "ole32",
        "d3d11",
        "d3dcompiler",
        "dxgi",
        "gdi32",
        "gdiplus",
        "user32",
        "wtsapi32",
        "comctl32",
    ] {
        println!("cargo:rustc-link-lib={name}");
    }
    println!("cargo:rerun-if-changed=../native");
    println!("cargo:rerun-if-changed=ui");
    tauri_build::build()
}
