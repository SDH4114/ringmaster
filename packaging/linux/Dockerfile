# Builds and tests Ringmaster for Linux. Ubuntu 22.04 (glibc 2.35), so the
# binary also runs on newer Ubuntu, Debian 12, Fedora and Arch.
#   docker build --platform linux/amd64 -f packaging/linux/Dockerfile -t ring-build .
FROM ubuntu:22.04

ENV DEBIAN_FRONTEND=noninteractive
RUN apt-get update && apt-get install -y --no-install-recommends \
        ca-certificates curl build-essential pkg-config git file \
        zsh bash fish \
        fontconfig fonts-dejavu-core fonts-noto-color-emoji \
        poppler-utils imagemagick \
        rpm dpkg-dev \
        xvfb xauth mesa-vulkan-drivers libvulkan1 libegl1 libgl1-mesa-dri \
        libxkbcommon0 libxkbcommon-x11-0 libx11-6 libx11-xcb1 libxcursor1 libxrandr2 libxi6 \
        libwayland-client0 libwayland-cursor0 libwayland-egl1 \
        x11-utils x11-apps xdotool \
    && rm -rf /var/lib/apt/lists/*

# The same Rust as the macOS build (rustc 1.97).
ENV RUSTUP_HOME=/opt/rustup CARGO_HOME=/opt/cargo PATH=/opt/cargo/bin:$PATH
RUN curl -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal \
        --default-toolchain 1.97.1 --component clippy,rustfmt

WORKDIR /src
