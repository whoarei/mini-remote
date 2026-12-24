//! Single-screen viewer and Android bindings.
#[cfg(target_os = "android")]
mod android;
#[cfg(all(target_os = "android", feature = "test-peer"))]
mod fixture;
#[cfg(target_os = "android")]
mod session;
