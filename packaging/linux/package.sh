#!/bin/bash
# Packs target/release/ring into dist/: a tarball, a .deb and an .rpm for
# this machine's architecture, plus an Arch PKGBUILD for the tarball.
# Runs inside the build image (packaging/linux/Dockerfile): needs dpkg-deb,
# rpmbuild and ImageMagick. Usage: packaging/linux/package.sh
set -euo pipefail
cd "$(dirname "$0")/../.."

VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
ARCH=$(uname -m) # x86_64 | aarch64
case "$ARCH" in
  x86_64) DEB_ARCH=amd64 ;;
  aarch64) DEB_ARCH=arm64 ;;
  *) echo "unsupported architecture $ARCH" >&2; exit 1 ;;
esac
NAME="ringmaster-$VERSION-linux-$ARCH"
DIST=dist
BIN=target/release/ring
[ -x "$BIN" ] || cargo build --release --locked
mkdir -p "$DIST"

# The installed tree, shared by every format.
ROOT=$(mktemp -d)
trap 'rm -rf "$ROOT"' EXIT
install -Dm755 "$BIN" "$ROOT/usr/bin/ring"
install -Dm644 packaging/linux/ringmaster.desktop "$ROOT/usr/share/applications/ringmaster.desktop"
for size in 32 64 128 256 512; do
  dir="$ROOT/usr/share/icons/hicolor/${size}x${size}/apps"
  mkdir -p "$dir"
  convert assets/icon.png -resize "${size}x${size}" "$dir/ringmaster.png"
done
install -Dm644 LICENSE "$ROOT/usr/share/licenses/ringmaster/LICENSE"
install -Dm644 README.md "$ROOT/usr/share/doc/ringmaster/README.md"

# 1. Tarball: the same tree under one folder, with install.sh.
TAR=$(mktemp -d)
cp -r "$ROOT" "$TAR/$NAME"
cat > "$TAR/$NAME/install.sh" <<'SH'
#!/bin/sh
# Installs Ringmaster into PREFIX (default /usr/local; PREFIX=~/.local works
# without root).
set -eu
PREFIX=${PREFIX:-/usr/local}
here=$(cd "$(dirname "$0")" && pwd)
mkdir -p "$PREFIX"
cp -r "$here/usr/." "$PREFIX/"
if command -v update-desktop-database >/dev/null; then
  update-desktop-database "$PREFIX/share/applications" 2>/dev/null || true
fi
if command -v gtk-update-icon-cache >/dev/null; then
  gtk-update-icon-cache -q "$PREFIX/share/icons/hicolor" 2>/dev/null || true
fi
echo "Ringmaster installed in $PREFIX (run: ring)"
SH
chmod 755 "$TAR/$NAME/install.sh"
tar -C "$TAR" -czf "$DIST/$NAME.tar.gz" "$NAME"
rm -rf "$TAR"

# 2. .deb (Ubuntu, Debian, Mint, Pop!_OS).
DEB=$(mktemp -d)
cp -r "$ROOT/." "$DEB/"
mkdir -p "$DEB/DEBIAN"
mv "$DEB/usr/share/licenses/ringmaster/LICENSE" "$DEB/usr/share/doc/ringmaster/copyright"
rm -rf "$DEB/usr/share/licenses"
SIZE=$(du -sk "$DEB/usr" | cut -f1)
cat > "$DEB/DEBIAN/control" <<CONTROL
Package: ringmaster
Version: $VERSION
Architecture: $DEB_ARCH
Maintainer: Haos <noreply@github.com>
Installed-Size: $SIZE
Section: x11
Priority: optional
Homepage: https://github.com/SDH4114/ringmaster
Depends: libc6 (>= 2.35), libxkbcommon0, libxkbcommon-x11-0, libx11-6, libx11-xcb1, libxcursor1, libxrandr2, libxi6, fontconfig, libvulkan1 | libegl1
Recommends: libwayland-client0, libwayland-cursor0, libwayland-egl1, mesa-vulkan-drivers | libgl1-mesa-dri, fonts-dejavu-core, fonts-noto-color-emoji, wl-clipboard | xclip | xsel, libnotify-bin, zenity | kdialog, git
Suggests: poppler-utils, imagemagick, pipewire-bin | pulseaudio-utils, sound-theme-freedesktop
Description: terminal for running and watching many coding agents
 Ringmaster is a GPU-drawn terminal (wgpu) with spaces, tabs and splits,
 a core that keeps terminals alive, agent status in a sidebar, a command
 palette, a built-in code editor (ring edit) and a picture/PDF viewer
 (ring view).
CONTROL
cat > "$DEB/DEBIAN/postinst" <<'SH'
#!/bin/sh
set -e
if command -v update-desktop-database >/dev/null; then
  update-desktop-database -q /usr/share/applications || true
fi
if command -v gtk-update-icon-cache >/dev/null; then
  gtk-update-icon-cache -q /usr/share/icons/hicolor || true
fi
SH
chmod 755 "$DEB/DEBIAN/postinst"
dpkg-deb --root-owner-group --build "$DEB" "$DIST/ringmaster_${VERSION}_${DEB_ARCH}.deb" >/dev/null
rm -rf "$DEB"

# 3. .rpm (Fedora, RHEL/Rocky/Alma 9+, openSUSE).
RPM=$(mktemp -d)
mkdir -p "$RPM"/{BUILD,RPMS,SOURCES,SPECS,SRPMS}
cat > "$RPM/SPECS/ringmaster.spec" <<SPEC
Name:           ringmaster
Version:        $VERSION
Release:        1
Summary:        Terminal for running and watching many coding agents
License:        MIT
URL:            https://github.com/SDH4114/ringmaster
BuildArch:      $ARCH
Requires:       libxkbcommon libxkbcommon-x11 libX11 libX11-xcb libXcursor libXrandr libXi fontconfig
Requires:       (vulkan-loader or mesa-libEGL or libvulkan1 or Mesa-libEGL1)
Recommends:     libwayland-client libwayland-cursor libwayland-egl
Recommends:     (mesa-vulkan-drivers or mesa-dri-drivers)
Recommends:     (wl-clipboard or xclip or xsel)
Recommends:     libnotify zenity git
Suggests:       poppler-utils ImageMagick google-noto-color-emoji-fonts

%description
Ringmaster is a GPU-drawn terminal (wgpu) with spaces, tabs and splits, a core
that keeps terminals alive, agent status in a sidebar, a command palette, a
built-in code editor (ring edit) and a picture/PDF viewer (ring view).

%install
cp -a $ROOT/. %{buildroot}/

%files
/usr/bin/ring
/usr/share/applications/ringmaster.desktop
/usr/share/icons/hicolor/*/apps/ringmaster.png
/usr/share/doc/ringmaster/README.md
%license /usr/share/licenses/ringmaster/LICENSE
SPEC
rpmbuild --quiet --define "_topdir $RPM" --define "_build_id_links none" \
  --define "__strip /bin/true" -bb "$RPM/SPECS/ringmaster.spec"
cp "$RPM"/RPMS/*/ringmaster-*.rpm "$DIST/"
rm -rf "$RPM"

# 4. Arch Linux (Manjaro, EndeavourOS): a PKGBUILD for the release tarball.
SUM=$(sha256sum "$DIST/$NAME.tar.gz" | cut -d' ' -f1)
mkdir -p "$DIST/arch-$ARCH"
cat > "$DIST/arch-$ARCH/PKGBUILD" <<PKG
# Ringmaster from its release tarball: makepkg -si
pkgname=ringmaster-bin
pkgver=$VERSION
pkgrel=1
pkgdesc="Terminal for running and watching many coding agents"
arch=('$ARCH')
url="https://github.com/SDH4114/ringmaster"
license=('MIT')
depends=('glibc' 'libxkbcommon' 'libxkbcommon-x11' 'libx11' 'libxcursor' 'libxrandr' 'libxi'
         'fontconfig' 'vulkan-icd-loader')
optdepends=('wl-clipboard: clipboard on Wayland'
            'xclip: clipboard on X11'
            'libnotify: notifications'
            'zenity: confirmation and folder dialogs'
            'poppler: PDFs in ring view'
            'imagemagick: pictures other than PNG in ring view'
            'noto-fonts-emoji: color emoji'
            'ttf-dejavu: fallback symbols')
provides=('ringmaster')
conflicts=('ringmaster')
source=("https://github.com/SDH4114/ringmaster/releases/download/v\$pkgver/$NAME.tar.gz")
sha256sums=('$SUM')

package() {
  cp -a "\$srcdir/$NAME/usr" "\$pkgdir/"
}
PKG

ls -l "$DIST"
