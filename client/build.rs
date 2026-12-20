fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux") {
        println!("cargo:rerun-if-changed=ui");
        tauri_build::build();
        return;
    }
    // The elevated broker has no dependency on WebView, the user installation
    // or datachannel.dll. Ship it inside the normal, per-user executable.
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    let compiler = cc::Build::new().cpp(true).get_compiler();
    let status = compiler
        .to_command()
        .current_dir(&out)
        .args([
            "/nologo",
            "/std:c++20",
            "/utf-8",
            "/EHsc",
            "/MT",
            "/O2",
            "/W4",
            "/WX",
            "/guard:cf",
            "/DUNICODE",
            "/D_UNICODE",
            "/Fe:MiniRemoteSession.exe",
        ])
        .arg(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../native/session_service.cpp"))
        .args([
            "/link",
            "/SUBSYSTEM:WINDOWS",
            "/GUARD:CF",
            "/DYNAMICBASE",
            "advapi32.lib",
            "wtsapi32.lib",
            "user32.lib",
            "shell32.lib",
            "ole32.lib",
            "bcrypt.lib",
        ])
        .status()
        .expect("build Windows session service");
    assert!(
        status.success(),
        "Windows session service compilation failed"
    );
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
        "ws2_32",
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
