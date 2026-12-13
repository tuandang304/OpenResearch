#!/usr/bin/env bash
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
hosts="$root/target/host-binaries"

NODE_OPTIONS="${NODE_OPTIONS:---max-old-space-size=6144}" pnpm --dir "$root/ui" build
node "$root/scripts/build-host.mjs" --out-dir "$hosts" \
  --target x86_64-unknown-linux-musl --target aarch64-unknown-linux-musl
for arch in x86_64 aarch64; do
  test -s "$hosts/orx-host-linux-$arch" || { echo "Missing $hosts/orx-host-linux-$arch" >&2; exit 1; }
done
ORX_EMBED_HOST_DIR="$hosts" cargo build --release --manifest-path "$root/Cargo.toml"

if [ -n "${ORX_HOST_BIN_DIR:-}" ]; then
  echo "Warning: ORX_HOST_BIN_DIR=$ORX_HOST_BIN_DIR overrides the embedded orx-host; unset it." >&2
fi
echo "Built $root/target/release/orx with embedded orx-host (linux x86_64, aarch64). Restart orx to use it."
