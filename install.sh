#!/bin/sh
# Builds Maev from source and installs it to /Applications.
set -e
command -v xcrun >/dev/null || { echo "Maev needs Xcode (or its command line tools): xcode-select --install"; exit 1; }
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
echo "Maev is installed. Opening it..."
open /Applications/Maev.app
