# syntax=docker/dockerfile:1
# Build with --platform linux/arm64. Never expose host hardware to the builder.
FROM debian:bookworm-slim AS native
RUN test "$(dpkg --print-architecture)" = arm64 && \
    apt-get update && apt-get install -y --no-install-recommends \
    g++ pkg-config libdrm-dev binutils && rm -rf /var/lib/apt/lists/*
WORKDIR /work
COPY probe.cpp probe.sh ./
RUN --mount=type=bind,from=rksdk,target=/sdk,ro \
    RK_HEADERS=/sdk/include RK_LIBS=/sdk/lib LINK_ONLY=1 \
    sh probe.sh /work/mini-rk-probe

FROM scratch AS probe
COPY --from=native /work/mini-rk-probe /

# Optional base for the future Rust/Tauri application, separate from the small probe.
FROM rust:1.95-bookworm AS toolchain
# Leave room for other WSL workloads. Override per build when appropriate.
ENV CARGO_BUILD_JOBS=2 CMAKE_BUILD_PARALLEL_LEVEL=2
RUN test "$(dpkg --print-architecture)" = arm64 && \
    apt-get update && apt-get install -y --no-install-recommends \
    cmake ninja-build pkg-config libclang-dev libsqlite3-dev libssl-dev libdrm-dev \
    libgtk-3-dev libwebkit2gtk-4.1-dev libayatana-appindicator3-dev \
    librsvg2-dev libx11-dev libxrandr-dev libxtst-dev libxfixes-dev \
    libavahi-client-dev file patchelf dpkg-dev && rm -rf /var/lib/apt/lists/*
WORKDIR /work
COPY --from=native /work/mini-rk-probe /usr/local/bin/
RUN rustc -vV | grep 'host: aarch64-unknown-linux-gnu' && \
    pkg-config --exists gtk+-3.0 webkit2gtk-4.1 libdrm x11 xrandr xtst xfixes
