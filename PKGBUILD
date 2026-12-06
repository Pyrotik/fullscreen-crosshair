# Maintainer: pyro pik
# v2: installs alongside the original `crosshair-rs` package (different binary/desktop/icon names).
pkgname=crosshair-rs-v2
pkgver=0.2.0
pkgrel=1
pkgdesc="Tiny click-through always-on-top crosshair overlay for X11 - v2: smoother settings UI, hex colour fields, tray icon colour, hide while mouse held"
arch=('x86_64')
url="https://github.com/Pyrotik/fullscreen-crosshair"
license=('MIT')
depends=('glibc' 'gcc-libs')            # that's all: no Qt, no GTK, no GL
optdepends=('picom: compositor for true opacity (without one the crosshair is drawn as a shaped, fully opaque window)')
makedepends=('cargo')
source=("fullscreen-crosshair-rs-v2.tar.gz")   # tarball of this directory (contains fullscreen-crosshair-rs-v2/)
sha256sums=('SKIP')

prepare() {
  cd fullscreen-crosshair-rs-v2
  cargo fetch --locked --target "$CARCH-unknown-linux-gnu"
}

build() {
  cd fullscreen-crosshair-rs-v2
  export RUSTUP_TOOLCHAIN=stable CARGO_TARGET_DIR=target
  cargo build --release --frozen
}

check() {
  cd fullscreen-crosshair-rs-v2
  export RUSTUP_TOOLCHAIN=stable
  ./target/release/crosshair-rs-v2 --help >/dev/null
}

package() {
  cd fullscreen-crosshair-rs-v2
  install -Dm755 target/release/crosshair-rs-v2 "$pkgdir/usr/bin/crosshair-rs-v2"
  install -Dm644 crosshair-rs-v2.desktop "$pkgdir/usr/share/applications/crosshair-rs-v2.desktop"
  install -Dm644 assets/crosshair-rs-v2.svg "$pkgdir/usr/share/icons/hicolor/scalable/apps/crosshair-rs-v2.svg"
  install -Dm644 LICENSE "$pkgdir/usr/share/licenses/$pkgname/LICENSE"
  install -Dm644 assets/DejaVu-LICENSE.txt "$pkgdir/usr/share/licenses/$pkgname/DejaVu-LICENSE.txt"
}
