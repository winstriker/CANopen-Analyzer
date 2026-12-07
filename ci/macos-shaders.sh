#!/bin/sh
# Regenerates ci/gpui-pre-apple-<version>.metal. Run it on a Mac after gpui-pre-apple changes version
# in Cargo.lock. gpui's macOS build script only runs on macOS hosts, so CI (which cross-builds the
# macOS app on Linux) drops this file into its OUT_DIR instead. Metal compiles it at app startup.
set -eu
cd "$(dirname "$0")/.."
version=$(awk '/^name = "gpui-pre-apple"$/ { getline; gsub(/"/, "", $3); print $3 }' Cargo.lock)
cargo build --release -p gpui-pre-apple
file=$(find target/release/build -path "*gpui-pre-apple*" -name stitched_shaders.metal -exec ls -t {} + | head -1)
rm -f ci/gpui-pre-apple-*.metal
cp "$file" "ci/gpui-pre-apple-$version.metal"
echo "wrote ci/gpui-pre-apple-$version.metal"
