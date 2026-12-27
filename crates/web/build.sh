#!/usr/bin/env bash
# Builds the web demonstration into dist/. Installs missing tools, so it also runs on a host
# that has neither Rust nor wasm-bindgen.
set -euo pipefail
cd "$(dirname "$0")/../.."

VERSION=0.2.131 # Must match Cargo.toml.
NAME="wasm-bindgen-$VERSION-x86_64-unknown-linux-musl"
TOOLS="$PWD/target/tools"

if ! command -v cargo >/dev/null; then
  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal
  . "$HOME/.cargo/env"
fi
rustup target add wasm32-unknown-unknown
if [ ! -x "$TOOLS/$NAME/wasm-bindgen" ]; then
  mkdir -p "$TOOLS"
  curl -sSfL "https://github.com/wasm-bindgen/wasm-bindgen/releases/download/$VERSION/$NAME.tar.gz" |
    tar -xz -C "$TOOLS"
fi

cargo build --release --locked -p edgepredict-web --target wasm32-unknown-unknown
rm -rf dist && mkdir dist
"$TOOLS/$NAME/wasm-bindgen" --target web --no-typescript --out-dir dist \
  target/wasm32-unknown-unknown/release/edgepredict_web.wasm
sed -e '/<!-- The web demonstration/{r crates/web/demo.html
d}' crates/server/src/dashboard.html > dist/index.html
grep -q demoSource.= dist/index.html
ls -l dist
