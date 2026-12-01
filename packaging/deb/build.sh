#!/bin/sh
set -eu

root_dir=$(CDPATH='' cd -- "$(dirname -- "$0")/../.." && pwd)
version=${SHAMAR_PACKAGE_VERSION:-$(sed -n 's/^version = "\(.*\)"/\1/p' "$root_dir/Cargo.toml" | head -n 1)}
architecture=$(dpkg --print-architecture)

case "$version" in
  ''|*[!0-9A-Za-z.+:~_-]*)
    printf '%s\n' "Invalid Debian package version: $version" >&2
    exit 1
    ;;
esac

if [ "$architecture" != amd64 ]; then
  printf '%s\n' "Shamar packages are built for amd64; found $architecture." >&2
  exit 1
fi

for binary in shamar shamar-service shamar-admin; do
  if [ ! -x "$root_dir/target/release/$binary" ]; then
    printf '%s\n' "Build target/release/$binary before making the package." >&2
    exit 1
  fi
done

staging=$(mktemp -d)
cleanup() {
  rm -rf -- "$staging"
}
trap cleanup EXIT
package_root="$staging/package"
dist_dir="$root_dir/dist"
mkdir -p \
  "$package_root/DEBIAN" \
  "$package_root/usr/bin" \
  "$package_root/usr/lib/systemd/system" \
  "$package_root/usr/share/applications" \
  "$package_root/usr/share/icons/hicolor/512x512/apps" \
  "$package_root/usr/share/doc/shamar" \
  "$package_root/etc/pam.d" \
  "$dist_dir"

for binary in shamar shamar-service shamar-admin; do
  install -m 0755 "$root_dir/target/release/$binary" "$package_root/usr/bin/$binary"
done
install -m 0644 "$root_dir/packaging/pam/shamar" "$package_root/etc/pam.d/shamar"
install -m 0644 "$root_dir/packaging/systemd/shamar.service" "$package_root/usr/lib/systemd/system/shamar.service"
install -m 0644 "$root_dir/packaging/shamar.desktop" "$package_root/usr/share/applications/shamar.desktop"
install -m 0644 "$root_dir/shamar.png" "$package_root/usr/share/icons/hicolor/512x512/apps/shamar.png"
install -m 0644 "$root_dir/README.md" "$package_root/usr/share/doc/shamar/README.md"
install -m 0644 "$root_dir/LICENSE" "$package_root/usr/share/doc/shamar/copyright"
install -m 0755 "$root_dir/packaging/deb/postinst" "$package_root/DEBIAN/postinst"
install -m 0755 "$root_dir/packaging/deb/prerm" "$package_root/DEBIAN/prerm"
install -m 0755 "$root_dir/packaging/deb/postrm" "$package_root/DEBIAN/postrm"
printf '%s\n' '/etc/pam.d/shamar' > "$package_root/DEBIAN/conffiles"

cat > "$package_root/DEBIAN/control" <<EOF
Package: shamar
Version: $version
Section: utils
Priority: optional
Architecture: $architecture
Maintainer: Shamar maintainers
Depends: libgtk-4-1, libpam0g, libpam-google-authenticator, pkexec, systemd
Description: authenticator-protected browser profiles
 Shamar asks for an authenticator code before opening a protected Chromium or Chrome profile.
EOF

package_file="$dist_dir/shamar_${version}_${architecture}.deb"
dpkg-deb --build --root-owner-group "$package_root" "$package_file"
printf 'Created %s\n' "$package_file"
