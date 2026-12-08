#!/bin/sh
# Builds Maev from source and installs it to /Applications.
set -e
# /usr/bin/xcrun exists even without the tools, so ask xcode-select instead.
xcode-select -p >/dev/null 2>&1 || { xcode-select --install; echo "Install Apple's command line tools in the window that opened, then run this again."; exit 1; }
if ! command -v cargo >/dev/null; then
  echo "Installing Rust..."
  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y
  . "$HOME/.cargo/env"
fi
dir=$(mktemp -d)
git clone --depth 1 https://github.com/ujj-exe/maev-browser "$dir"
cd "$dir"
cargo build --release --bin maev --bin bundle
./target/release/bundle >/dev/null
rm -rf /Applications/Maev.app
cp -R target/bundle/maev.app /Applications/Maev.app
rm -rf "$dir"
# Maev's updater runs this too and restarts into the new build itself.
[ -n "$MAEV_UPDATE" ] && exit 0
echo "Maev is installed. Opening it..."
open /Applications/Maev.app
