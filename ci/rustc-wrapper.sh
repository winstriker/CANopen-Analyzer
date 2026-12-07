#!/bin/sh
# RUSTC_WRAPPER for the macOS build on Linux. gpui-pre-apple's build script writes stitched_shaders.metal
# only on a macOS host, so this puts the committed copy ($METAL_SHADERS) into its OUT_DIR before rustc runs.
if [ "$CARGO_PKG_NAME" = gpui-pre-apple ] && [ -n "$OUT_DIR" ]; then
    cp "$METAL_SHADERS" "$OUT_DIR/stitched_shaders.metal" || exit 1
fi
exec "$@"
