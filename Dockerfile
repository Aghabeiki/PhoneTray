# The offline build image, created by scripts/build-image.sh.
# Every network download happens inside a RUN below; no host-side fetch.
# The base is pinned by digest; apt packages are whatever Debian bookworm
# serves on the day the image is built.
FROM debian:bookworm-slim@sha256:8fc23199a66929a35c183c2592c022cd5a99f07fd512fc0e1b9cee4b7329fe2c

ENV DEBIAN_FRONTEND=noninteractive

# Base build tools + iced Linux dependencies
RUN apt-get update \
    && apt-get install -y --no-install-recommends \
        build-essential \
        python3 \
        pkg-config \
        cmake \
        git \
        ca-certificates \
        curl \
        zip \
        unzip \
        libxkbcommon-dev \
        libfontconfig1-dev \
        libfreetype-dev \
        wayland-protocols \
        libasound2-dev \
    && rm -rf /var/lib/apt/lists/*

# Rust toolchain 1.85.1 via rustup
ENV RUSTUP_HOME=/usr/local/rustup \
    CARGO_HOME=/usr/local/cargo \
    RUSTUP_TOOLCHAIN=1.85.1
RUN curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs \
        | sh -s -- -y --default-toolchain 1.85.1 --profile minimal --no-modify-path \
    && "$CARGO_HOME/bin/rustup" component add --toolchain 1.85.1 rustfmt clippy \
    && "$CARGO_HOME/bin/rustc" --version \
    && "$CARGO_HOME/bin/cargo-fmt" --version \
    && "$CARGO_HOME/bin/cargo-clippy" --version

# Fetch the lockfile-pinned Rust dependency graph while the build has network
# access. Runtime verification can therefore run Cargo fully offline.
WORKDIR /dependency-cache
COPY Cargo.toml Cargo.lock ./
RUN mkdir -p src \
    && printf 'fn main() {}\n' > src/main.rs \
    && "$CARGO_HOME/bin/cargo" fetch --locked

# Eclipse Temurin JDK 17.0.13+11 (x64 linux hotspot)
RUN set -eux \
    && curl --proto '=https' --tlsv1.2 -sSfL \
        -o /tmp/temurin17.tar.gz \
        "https://github.com/adoptium/temurin17-binaries/releases/download/jdk-17.0.13%2B11/OpenJDK17U-jdk_x64_linux_hotspot_17.0.13_11.tar.gz" \
    && echo "8682892fc02965930b9022c066fa164dd6f458ef4a5dc262016aa28333b30f49  /tmp/temurin17.tar.gz" | sha256sum -c - \
    && mkdir -p /opt/java \
    && tar -xzf /tmp/temurin17.tar.gz -C /opt/java \
    && mv /opt/java/jdk-17.0.13+11 /opt/java/temurin-17 \
    && rm -f /tmp/temurin17.tar.gz \
    && /opt/java/temurin-17/bin/javac -version

# Android SDK command-line tools + platform 34 + build-tools 34.0.0 (provides d8)
ENV ANDROID_HOME=/opt/android-sdk
RUN set -eux \
    && export JAVA_HOME=/opt/java/temurin-17 \
    && export PATH="$JAVA_HOME/bin:$ANDROID_HOME/cmdline-tools/latest/bin:$PATH" \
    && mkdir -p "$ANDROID_HOME/cmdline-tools" \
    && curl --proto '=https' --tlsv1.2 -sSfL \
        -o /tmp/cmdline-tools.zip \
        "https://dl.google.com/android/repository/commandlinetools-linux-11076708_latest.zip" \
    && unzip -q /tmp/cmdline-tools.zip -d "$ANDROID_HOME/cmdline-tools" \
    && mv "$ANDROID_HOME/cmdline-tools/cmdline-tools" "$ANDROID_HOME/cmdline-tools/latest" \
    && rm -f /tmp/cmdline-tools.zip \
    && yes | "$ANDROID_HOME/cmdline-tools/latest/bin/sdkmanager" --licenses \
    && "$ANDROID_HOME/cmdline-tools/latest/bin/sdkmanager" "platforms;android-34" "build-tools;34.0.0" \
    && test -x "$ANDROID_HOME/build-tools/34.0.0/d8" \
    && test -f "$ANDROID_HOME/platforms/android-34/android.jar"

# Final environment
ENV TMPDIR=/work/tmp \
    JAVA_HOME=/opt/java/temurin-17 \
    PATH="/usr/local/cargo/bin:/opt/java/temurin-17/bin:/opt/android-sdk/cmdline-tools/latest/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin"

WORKDIR /work
