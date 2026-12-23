pkgname=savetwitter
pkgver=0.1.0
pkgrel=1
pkgdesc='Rust CLI for downloading media from public X/Twitter posts'
arch=('x86_64' 'aarch64')
url='https://github.com/poti/savetwitter'
license=('unknown')
depends=('glibc')
makedepends=('cargo' 'rust')
optdepends=('ffmpeg: convert X GIF videos to GIF files (required when downloading GIFs)')
source=()
sha256sums=()

prepare() {
  local build_dir="$srcdir/$pkgname-$pkgver"

  mkdir -p "$build_dir/src"
  install -m644 "$startdir/Cargo.toml" "$build_dir/Cargo.toml"
  install -m644 "$startdir/Cargo.lock" "$build_dir/Cargo.lock"
  install -m644 "$startdir/README.md" "$build_dir/README.md"
  install -m644 "$startdir/src/main.rs" "$build_dir/src/main.rs"
}

build() {
  cd "$srcdir/$pkgname-$pkgver"
  cargo build --release --locked
}

package() {
  cd "$srcdir/$pkgname-$pkgver"
  install -Dm755 target/release/savetwitter "$pkgdir/usr/bin/savetwitter"
  install -Dm644 README.md "$pkgdir/usr/share/doc/$pkgname/README.md"
}
