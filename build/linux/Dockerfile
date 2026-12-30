# The Rust toolchain and offline registry are mounted only at build time.
FROM ubuntu:22.04 AS sdk
ARG DEB_ARCH=amd64
ARG UBUNTU_MIRROR
ARG UBUNTU_PORTS
COPY build/linux/sdk.sh /tmp/sdk.sh
RUN bash /tmp/sdk.sh "${DEB_ARCH}"
FROM sdk AS rtc
COPY .cache/libdatachannel-v0.25.0.zip /tmp/lib.zip
RUN echo '237bef682765b9cdc455b705618e2bae9468bb68673ce5c4b1c510dad978beff  /tmp/lib.zip' | sha256sum -c - && \
    unzip -q /tmp/lib.zip -d /tmp/rtc && \
    case "$DEB_ARCH" in amd64) cpu=x86_64;; arm64) cpu=aarch64;; esac && \
    triple=$cpu-linux-gnu && lib=/usr/lib/$triple && \
    PKG_CONFIG_LIBDIR=$lib/pkgconfig:/usr/share/pkgconfig \
    cmake -G Ninja -S /tmp/rtc -B /tmp/rtc-build -DCMAKE_SYSTEM_NAME=Linux \
      -DOPENSSL_INCLUDE_DIR=/usr/include -DOPENSSL_CRYPTO_LIBRARY=$lib/libcrypto.so \
      -DOPENSSL_SSL_LIBRARY=$lib/libssl.so -DCMAKE_SYSTEM_PROCESSOR=$cpu \
      -DCMAKE_C_COMPILER=$triple-gcc -DCMAKE_CXX_COMPILER=$triple-g++ \
      -DCMAKE_BUILD_TYPE=Release -DCMAKE_CXX_FLAGS_RELEASE="-O2 -DNDEBUG" \
      -DNO_EXAMPLES=ON -DNO_TESTS=ON -DNO_WEBSOCKET=ON -DCMAKE_INSTALL_PREFIX=/opt/rtc && \
    cmake --build /tmp/rtc-build --target datachannel -j 4 && cmake --install /tmp/rtc-build && \
    rm -rf /tmp/lib.zip /tmp/rtc /tmp/rtc-build
ENV DEB_ARCH=${DEB_ARCH} RTC_PREFIX=/opt/rtc
WORKDIR /src
