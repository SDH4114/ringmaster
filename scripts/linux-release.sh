#!/bin/sh
# Builds Ringmaster for Linux in Docker and packs it (tar.gz, .deb, .rpm,
# Arch PKGBUILD) into dist/. Both architectures by default; on Apple
# silicon arm64 is native and x86_64 runs emulated (slower).
# Usage: scripts/linux-release.sh [x86_64|aarch64]...
set -eu
cd "$(dirname "$0")/.."
ARCHES=${*:-"aarch64 x86_64"}
for arch in $ARCHES; do
  case "$arch" in
    x86_64) platform=linux/amd64 ;;
    aarch64) platform=linux/arm64 ;;
    *) echo "unknown architecture $arch" >&2; exit 1 ;;
  esac
  echo "== $arch"
  docker build --platform "$platform" -f packaging/linux/Dockerfile -t "ring-build:$arch" .
  docker run --rm --platform "$platform" \
    -v "$PWD":/src \
    -v "ring-cargo-$arch":/opt/cargo/registry \
    -v "ring-target-$arch":/src/target \
    "ring-build:$arch" \
    sh -c 'cargo build --release --locked && packaging/linux/package.sh'
done
