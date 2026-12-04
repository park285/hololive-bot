#!/bin/sh
set -eu

[ $# -eq 3 ] || {
  echo "usage: $0 <source-root> <dest-root> <amd64|arm64>" >&2
  exit 2
}
src=$1
dest=$2
case "$3" in
  amd64)
    triplet=x86_64-linux-gnu
    loader=lib64/ld-linux-x86-64.so.2
    machine=3e00
    ;;
  arm64)
    triplet=aarch64-linux-gnu
    loader=lib/ld-linux-aarch64.so.1
    machine=b700
    ;;
  *)
    echo "unsupported architecture: $3" >&2
    exit 2
    ;;
esac

copy_elf() {
  from=$1
  to=$2
  mkdir -p "$(dirname -- "$to")"
  cp -L "$from" "$to"
  magic=$(od -An -tx1 -N4 "$to" | tr -d ' \n')
  actual=$(od -An -tx1 -j18 -N2 "$to" | tr -d ' \n')
  if [ "$magic" != 7f454c46 ] || [ "$actual" != "$machine" ]; then
    echo "$from is not a $3 ELF file" >&2
    exit 1
  fi
}

for lib in libc.so.6 libm.so.6 libgcc_s.so.1; do
  copy_elf "$src/usr/lib/$triplet/$lib" "$dest/usr/lib/$triplet/$lib"
done
copy_elf "$src/$loader" "$dest/$loader"
mkdir -p "$dest/etc/ssl/certs" "$dest/tmp"
cp -L "$src/etc/ssl/certs/ca-certificates.crt" "$dest/etc/ssl/certs/ca-certificates.crt"
chmod 0644 "$dest/etc/ssl/certs/ca-certificates.crt"
chmod 1777 "$dest/tmp"
