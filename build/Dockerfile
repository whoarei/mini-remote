FROM debian:bookworm-slim AS deps
RUN dpkg --add-architecture arm64 && apt-get update && apt-get install -y --no-install-recommends g++-aarch64-linux-gnu cmake ninja-build libsqlite3-dev:arm64 libssl-dev:arm64 libdrm-dev:arm64 libx11-dev:arm64 libxtst-dev:arm64 pkg-config unzip git ca-certificates curl && rm -rf /var/lib/apt/lists/*
ENV PKG_CONFIG_LIBDIR=/usr/lib/aarch64-linux-gnu/pkgconfig:/usr/share/pkgconfig
WORKDIR /build
FROM deps AS rtc
COPY .cache/libdatachannel-v0.25.0.zip /tmp/lib.zip
RUN echo "237bef682765b9cdc455b705618e2bae9468bb68673ce5c4b1c510dad978beff  /tmp/lib.zip" | sha256sum -c - && unzip -q /tmp/lib.zip -d /tmp/rtc && ls /tmp/rtc
RUN cmake -G Ninja -S /tmp/rtc -B /tmp/rtc-build -DCMAKE_SYSTEM_NAME=Linux -DOPENSSL_INCLUDE_DIR=/usr/include -DOPENSSL_CRYPTO_LIBRARY=/usr/lib/aarch64-linux-gnu/libcrypto.so -DOPENSSL_SSL_LIBRARY=/usr/lib/aarch64-linux-gnu/libssl.so -DCMAKE_SYSTEM_PROCESSOR=aarch64 -DCMAKE_C_COMPILER=aarch64-linux-gnu-gcc -DCMAKE_CXX_COMPILER=aarch64-linux-gnu-g++ -DCMAKE_BUILD_TYPE=Release -DCMAKE_CXX_FLAGS_RELEASE="-O1 -DNDEBUG" -DNO_EXAMPLES=ON -DNO_TESTS=ON -DNO_WEBSOCKET=ON -DCMAKE_INSTALL_PREFIX=/opt/rtc && cmake --build /tmp/rtc-build --target datachannel -j 3 && cmake --install /tmp/rtc-build

# Public link-time SDK for hosted runners. Devices supply both libraries at runtime.
FROM rtc AS ci
RUN apt-get update && apt-get install -y --no-install-recommends patchelf && rm -rf /var/lib/apt/lists/*
COPY .cache/ci/mpp.tar.gz .cache/ci/rga.tar.gz /tmp/
RUN echo "82da3d7ea5926021d48fcaf56cde2e6cb39c3eaad11e06f3cf2a9bfbb3133852  /tmp/mpp.tar.gz" | sha256sum -c - && \
    echo "614280517e8c06bac350234f6fe3ec68a15ab1394dc964202ddeae955aef1cbd  /tmp/rga.tar.gz" | sha256sum -c - && \
    mkdir -p /sdk/include /sdk/lib /tmp/mpp /tmp/rga && \
    tar xf /tmp/mpp.tar.gz -C /tmp/mpp --strip-components=1 && \
    tar xf /tmp/rga.tar.gz -C /tmp/rga --strip-components=1 && \
    cmake -G Ninja -S /tmp/mpp -B /tmp/mpp-build -DCMAKE_BUILD_TYPE=Release -DBUILD_TEST=OFF \
      -DCMAKE_TOOLCHAIN_FILE=/tmp/mpp/build/linux/aarch64/arm.linux.cross.cmake -DTOOLCHAIN=aarch64-linux-gnu- && \
    cmake --build /tmp/mpp-build --target rockchip_mpp -j 3 && \
    cp -r /tmp/mpp/inc /sdk/include/rockchip && cp -r /tmp/rga/include /sdk/include/rga && \
    cp /tmp/mpp-build/mpp/librockchip_mpp.so.1 /sdk/lib/ && \
    cp /tmp/rga/libs/Linux/gcc-aarch64/librga.so /sdk/lib/librga.so.2 && \
    patchelf --set-soname librga.so.2 /sdk/lib/librga.so.2
ENV RK_HEADERS=/sdk/include RK_LIBS=/sdk/lib CXX=aarch64-linux-gnu-g++ RTC_PREFIX=/opt/rtc \
    HOST_LIB=/src/target/aarch64-unknown-linux-gnu/release/libmini_host.a OUT=/work
WORKDIR /src
