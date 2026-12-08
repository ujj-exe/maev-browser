#!/bin/sh
# Installs Maev to /Applications: the app GitHub builds from main (.github/workflows/release.yml).
# MAEV_SOURCE=1 builds from source instead, as does a first install when the download fails.
set -e
dir=$(mktemp -d)
zip=https://github.com/ujj-exe/maev-browser/releases/download/latest/Maev.zip
if [ -z "$MAEV_SOURCE" ] && curl -fsSL -m 600 "$zip" -o "$dir/Maev.zip" && ditto -x -k "$dir/Maev.zip" "$dir/app"; then
  app="$dir/app/maev.app"
elif [ -n "$MAEV_UPDATE" ]; then
  # Maev's updater: never fall back to an hour-long compile behind an "Updating…" button.
  rm -rf "$dir"; echo "Could not download Maev."; exit 1
else
  # /usr/bin/xcrun exists even without the tools, so ask xcode-select instead.
  xcode-select -p >/dev/null 2>&1 || { xcode-select --install; echo "Install Apple's command line tools in the window that opened, then run this again."; exit 1; }
  if ! command -v cargo >/dev/null; then
    echo "Installing Rust..."
    curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y
    . "$HOME/.cargo/env"
  fi
  git clone --depth 1 https://github.com/ujj-exe/maev-browser "$dir/src"
  cd "$dir/src"
  cargo build --release --bin maev --bin bundle
  ./target/release/bundle >/dev/null
  app="$dir/src/target/bundle/maev.app"
fi
rm -rf /Applications/Maev.app
ditto "$app" /Applications/Maev.app
cd /
rm -rf "$dir"
# Maev's updater runs this too and restarts into the new build itself.
[ -n "$MAEV_UPDATE" ] && exit 0
echo "Maev is installed. Opening it..."
open /Applications/Maev.app
