#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
dest=target/linux-x64
mkdir -p "$dest"
install -m 755 target/fast/yamusic-rs "$dest/yamusic-rs-fkc"
install -m 644 LICENSE README.md "$dest"
cd "$dest"
sha256sum yamusic-rs-fkc > SHA256SUMS.txt
tar -czf ../yamusic-rs-fkc-linux-x64.tar.gz yamusic-rs-fkc LICENSE README.md SHA256SUMS.txt
