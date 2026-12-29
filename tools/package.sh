#!/usr/bin/env bash
# Builds the program and an RPM in target/package: tools/package.sh
set -euo pipefail
cd "$(dirname "$0")/.."
root=$PWD version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
# Panic messages and asserts hold source paths. Without this the package would tell the builder's user name.
separator=$'\x1f'
CARGO_ENCODED_RUSTFLAGS="--remap-path-prefix=$HOME=/home${separator}--remap-path-prefix=${CARGO_HOME:-$HOME/.cargo}=/cargo${separator}--remap-path-prefix=$root=/buyur"
export CARGO_ENCODED_RUSTFLAGS CFLAGS="-ffile-prefix-map=$HOME=/home" CXXFLAGS="-ffile-prefix-map=$HOME=/home"
# Speech recognition for any computer with AVX2, not only for the one that builds it.
export GGML_NATIVE=OFF GGML_AVX=ON GGML_AVX2=ON GGML_FMA=ON GGML_F16C=ON GGML_BMI2=ON
cargo build --release --locked --target-dir target/package-build
program=target/package-build/release/buyur
if grep -qa -- "$HOME" "$program"; then
  echo "the program still holds the path $HOME" >&2
  exit 1
fi
# rpmbuild cannot work in a folder with a space in its name.
top=$(mktemp -d) out=$root/target/package
trap 'rm -rf "$top"' EXIT
mkdir -p "$out" "$top/in"
cp "$program" LICENSE assets/io.github.can5.buyur.desktop assets/io.github.can5.buyur.svg assets/fonts/OFL.txt "$top/in/"
cat > "$top/buyur.spec" <<SPEC
Name: buyur
Version: $version
Release: 1
Summary: Use a KDE desktop by talking or typing
License: MIT AND OFL-1.1
URL: https://github.com/Can-5/buyur
Requires: kwin-wayland, xdg-desktop-portal-kde, at-spi2-core, pipewire-utils, xdg-utils, glib2
%define _build_id_links none
%define source_date_epoch_from_changelog 0
%define debug_package %{nil}
%description
Buyur does in the window in front what you ask for by talking or typing. It needs KDE Plasma 6 on
Wayland and Claude Code with a signed-in account.
%install
install -Dm755 $top/in/buyur %{buildroot}/usr/bin/buyur
install -Dm644 $top/in/io.github.can5.buyur.desktop %{buildroot}/usr/share/applications/io.github.can5.buyur.desktop
install -Dm644 $top/in/io.github.can5.buyur.svg %{buildroot}/usr/share/icons/hicolor/scalable/apps/io.github.can5.buyur.svg
install -Dm644 $top/in/LICENSE %{buildroot}/usr/share/licenses/buyur/LICENSE
install -Dm644 $top/in/OFL.txt %{buildroot}/usr/share/licenses/buyur/OFL-Rubik.txt
%files
/usr/bin/buyur
/usr/share/applications/io.github.can5.buyur.desktop
/usr/share/icons/hicolor/scalable/apps/io.github.can5.buyur.svg
%license /usr/share/licenses/buyur
SPEC
rpmbuild -bb --quiet --define "_topdir $top/rpm" --define "_rpmdir $top/out" --define "_rpmfilename %%{NAME}-%%{VERSION}-%%{RELEASE}.%%{ARCH}.rpm" --define "_buildhost localhost" "$top/buyur.spec"
cp "$top"/out/*.rpm "$out/"
ls -l "$out"/*.rpm
