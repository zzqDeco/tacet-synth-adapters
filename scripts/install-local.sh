#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT_DIR"

if [[ -n "${TACET_SYNTH_ADAPTER_DIR:-}" ]]; then
    DEST_DIR="$TACET_SYNTH_ADAPTER_DIR"
elif [[ "$(uname -s)" == "Darwin" ]]; then
    DEST_DIR="$HOME/Library/Application Support/Tacet/synth-adapters"
else
    DEST_DIR="${XDG_CONFIG_HOME:-$HOME/.config}/tacet/synth-adapters"
fi

echo "Building external TSP v1 synth adapters (release)..."
cargo build --release --workspace

mkdir -p "$DEST_DIR/wasm"
install -m 755 target/release/tacet-adapter-sf2 "$DEST_DIR/tacet-adapter-sf2"
install -m 755 target/release/tacet-adapter-wasm "$DEST_DIR/tacet-adapter-wasm"
cp manifests/sf2.toml manifests/wasm-dsp.toml "$DEST_DIR/"

if [[ "$(uname -s)" == "Darwin" ]]; then
    install -m 755 target/release/tacet-adapter-au "$DEST_DIR/tacet-adapter-au"
    cp manifests/macos-au.toml "$DEST_DIR/"
fi

echo "Installed TSP v1 synth adapters into: $DEST_DIR"
ls -la "$DEST_DIR"
