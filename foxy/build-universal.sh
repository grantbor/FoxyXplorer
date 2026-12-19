#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")"
TARGET_DIR="$(cargo metadata --format-version 1 --no-deps --locked | python3 -c 'import json,sys; print(json.load(sys.stdin)["target_directory"])')"
cargo build -p foxyXplorer --release --locked --target aarch64-apple-darwin
cargo build -p foxyXplorer --release --locked --target x86_64-apple-darwin
mkdir -p "$TARGET_DIR/universal-apple-darwin/release"
lipo -create \
  "$TARGET_DIR/aarch64-apple-darwin/release/foxyxplorer-iced" \
  "$TARGET_DIR/x86_64-apple-darwin/release/foxyxplorer-iced" \
  -output "$TARGET_DIR/universal-apple-darwin/release/foxyxplorer-iced"
