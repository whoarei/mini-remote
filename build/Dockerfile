FROM debian:bookworm-slim AS deps
RUN dpkg --add-architecture arm64 && apt-get update && apt-get install -y --no-install-recommends g++-aarch64-linux-gnu cmake ninja-build libssl-dev:arm64 libdrm-dev:arm64 libx11-dev:arm64 libxtst-dev:arm64 pkg-config unzip git ca-certificates curl && rm -rf /var/lib/apt/lists/*
ENV PKG_CONFIG_LIBDIR=/usr/lib/aarch64-linux-gnu/pkgconfig:/usr/share/pkgconfig
WORKDIR /build
FROM deps AS rtc
COPY .cache/libdatachannel-v0.25.0.zip /tmp/lib.zip
RUN echo "237bef682765b9cdc455b705618e2bae9468bb68673ce5c4b1c510dad978beff  /tmp/lib.zip" | sha256sum -c - && unzip -q /tmp/lib.zip -d /tmp/rtc && ls /tmp/rtc
RUN cmake -G Ninja -S /tmp/rtc -B /tmp/rtc-build -DCMAKE_SYSTEM_NAME=Linux -DOPENSSL_INCLUDE_DIR=/usr/include -DOPENSSL_CRYPTO_LIBRARY=/usr/lib/aarch64-linux-gnu/libcrypto.so -DOPENSSL_SSL_LIBRARY=/usr/lib/aarch64-linux-gnu/libssl.so -DCMAKE_SYSTEM_PROCESSOR=aarch64 -DCMAKE_C_COMPILER=aarch64-linux-gnu-gcc -DCMAKE_CXX_COMPILER=aarch64-linux-gnu-g++ -DCMAKE_BUILD_TYPE=Release -DCMAKE_CXX_FLAGS_RELEASE="-O1 -DNDEBUG" -DNO_EXAMPLES=ON -DNO_TESTS=ON -DNO_WEBSOCKET=ON -DCMAKE_INSTALL_PREFIX=/opt/rtc && cmake --build /tmp/rtc-build --target datachannel -j 3 && cmake --install /tmp/rtc-build
