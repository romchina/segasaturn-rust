FROM ubuntu:24.04

ENV DEBIAN_FRONTEND=noninteractive
ENV PATH="/opt/sh2eb-elf/bin:/root/.cargo/bin:${PATH}"

RUN apt-get update && apt-get install -y --no-install-recommends \
    build-essential \
    bison \
    flex \
    texinfo \
    gawk \
    libgmp-dev \
    libmpfr-dev \
    libmpc-dev \
    zlib1g-dev \
    git \
    curl \
    ca-certificates \
    xz-utils \
    xorriso \
    python3 \
    pkg-config \
    && rm -rf /var/lib/apt/lists/*

# Step A: GNU Binutils 2.44 targeting big-endian SuperH SH-2 (sh2eb-elf).
RUN set -eu; \
    mkdir -p /tmp/binutils-build; \
    curl -fsSL https://ftpmirror.gnu.org/gnu/binutils/binutils-2.44.tar.xz -o /tmp/binutils-2.44.tar.xz; \
    tar -xf /tmp/binutils-2.44.tar.xz -C /tmp; \
    cd /tmp/binutils-build; \
    /tmp/binutils-2.44/configure \
      --target=sh2eb-elf \
      --prefix=/opt/sh2eb-elf \
      --disable-nls \
      --disable-werror; \
    make -j"$(nproc)"; \
    make install; \
    rm -rf /tmp/binutils-build /tmp/binutils-2.44 /tmp/binutils-2.44.tar.xz

# Step B: Clone rust-lang/rustc_codegen_gcc, install its pinned nightly, and build the backend.
RUN set -eu; \
    git clone --depth 1 https://github.com/rust-lang/rustc_codegen_gcc.git /opt/rustc_codegen_gcc; \
    CHANNEL="$(sed -n 's/^channel *= *"\([^"]*\)".*/\1/p' /opt/rustc_codegen_gcc/rust-toolchain.toml)"; \
    echo "Pinned Rust toolchain: ${CHANNEL}"; \
    curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain "${CHANNEL}"; \
    rustup component add --toolchain "${CHANNEL}" rust-src rustc-dev llvm-tools-preview; \
    cd /opt/rustc_codegen_gcc; \
    cargo +"${CHANNEL}" build --release

# Step C: Build rust-lang/gcc (exact commit pinned by libgccjit.version) for sh2eb-elf with libgccjit.
RUN set -eu; \
    GCC_REV="$(tr -d '[:space:]' < /opt/rustc_codegen_gcc/libgccjit.version)"; \
    echo "Pinned GCC commit: ${GCC_REV}"; \
    mkdir -p /tmp/gcc /tmp/gcc-build; \
    git -C /tmp/gcc init; \
    git -C /tmp/gcc fetch --depth 1 https://github.com/rust-lang/gcc.git "${GCC_REV}"; \
    git -C /tmp/gcc checkout FETCH_HEAD; \
    cd /tmp/gcc-build; \
    /tmp/gcc/configure \
      --target=sh2eb-elf \
      --prefix=/opt/sh2eb-elf \
      --enable-languages=c,jit \
      --enable-host-shared \
      --enable-checking=release \
      --with-cpu=m2 \
      --with-endian=big \
      --without-headers \
      --disable-bootstrap \
      --disable-multilib \
      --disable-nls \
      --disable-threads \
      --disable-libssp \
      --disable-libgomp \
      --disable-libquadmath \
      --disable-libatomic \
      --disable-decimal-float; \
    make -j"$(nproc)" all-gcc all-target-libgcc; \
    make install-gcc install-target-libgcc; \
    if [ ! -e /opt/sh2eb-elf/lib/libgccjit.so ]; then \
      found="$(find /opt/sh2eb-elf /tmp/gcc-build/gcc -name 'libgccjit.so*' -type f | head -n 1 || true)"; \
      if [ -n "${found}" ]; then \
        mkdir -p /opt/sh2eb-elf/lib; \
        cp -a "$(dirname "${found}")"/libgccjit.so* /opt/sh2eb-elf/lib/; \
        real_so="$(basename "$(find /opt/sh2eb-elf/lib -name 'libgccjit.so.*.*' | head -n 1)")"; \
        ln -sf "${real_so}" /opt/sh2eb-elf/lib/libgccjit.so; \
      fi; \
    fi; \
    ls -la /opt/sh2eb-elf/lib/libgccjit.so*; \
    sh2eb-elf-gcc --version; \
    rm -rf /tmp/gcc /tmp/gcc-build

# Step D: Build sh2eb-linker-wrapper.
COPY docker/sh2eb-linker-wrapper /tmp/sh2eb-linker-wrapper
RUN set -eu; \
    cd /tmp/sh2eb-linker-wrapper; \
    cargo build --release; \
    install -m 0755 target/release/sh2eb-linker-wrapper /opt/sh2eb-elf/bin/sh2eb-linker-wrapper; \
    rm -rf /tmp/sh2eb-linker-wrapper

# Step E: Fetch yaul-org/libyaul MIT-licensed IP.BIN blobs.
RUN set -eu; \
    mkdir -p /opt/saturn-ip/blobs; \
    BASE_URL="https://raw.githubusercontent.com/yaul-org/libyaul/develop/libyaul/ip/blobs"; \
    for f in sys_sec.bin sys_arej.bin sys_aret.bin sys_areu.bin sys_aree.bin sys_init.bin; do \
      curl -fsSL "${BASE_URL}/${f}" -o "/opt/saturn-ip/blobs/${f}"; \
    done; \
    ls -la /opt/saturn-ip/blobs

# Step F: GNU Binutils targeting Motorola 68000 (Saturn 11.3 MHz 68EC000 sound CPU).
RUN apt-get update && apt-get install -y --no-install-recommends \
    binutils-m68k-linux-gnu \
    && rm -rf /var/lib/apt/lists/*

COPY docker/iso2bin2352.py /usr/local/bin/iso2bin2352.py
RUN sed -i 's/\r$//' /usr/local/bin/iso2bin2352.py && chmod +x /usr/local/bin/iso2bin2352.py
COPY docker/build-saturn.sh /usr/local/bin/build-saturn
RUN sed -i 's/\r$//' /usr/local/bin/build-saturn && chmod +x /usr/local/bin/build-saturn

WORKDIR /workspace
ENTRYPOINT ["/usr/local/bin/build-saturn"]
