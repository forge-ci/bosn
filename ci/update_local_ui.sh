#!/usr/bin/env bash
# Rebuild the offline run explorer from the exact upstream revision.
set -euo pipefail
root="$(git -C "$(dirname "$0")" rev-parse --show-toplevel)"
upstream="${1:-$root/../forge-ci.com}"
revision=598cb68c55ebc8d76a1c24971ce77d727c9445f7
scratch="$(safe-mktemp /tmp/bosn-local-ui.XXXXXXXX)"
trap 'safe-rm -r "$scratch"' EXIT
git -C "$upstream" archive "$revision" frontend | tar -x -C "$scratch"
(
  cd "$scratch/frontend"
  cp "$root/ci/local-ui/controls.ts" src/run-views/
  cp "$root/crates/forge-events/ts/src/types.ts" src/vendor/forge-events/
  patch -p1 < "$root/ci/local-ui/upstream.patch"
  npm ci --no-audit --no-fund
  cat > vite.config.ts <<'VITE'
import { defineConfig } from "vite";
export default defineConfig({
  publicDir: false,
  build: {
    assetsDir: "local-ui",
    rollupOptions: {
      input: "v2.html",
      output: { entryFileNames: "local-ui/explorer.js", assetFileNames: "local-ui/explorer[extname]" },
    },
  },
});
VITE
  npm exec -- tsc --strict --noEmit --ignoreConfig --module esnext --moduleResolution bundler \
    --target es2022 --types vite/client src/run-views/main.ts
  npm exec -- vite build
  npm exec -- tsc --strict --ignoreConfig --module esnext --target es2022 \
    --outDir dist/local-ui "$root"/ci/local-ui/{console-panel,system-panel,novnc.d}.ts
)
assets="$root/crates/bosn-service/src/ci/ui/assets"
cp "$scratch/frontend/dist/v2.html" "$assets/explorer.html"
cp "$scratch/frontend/dist/local-ui/explorer.css" "$assets/"
{
  printf '/*! uPlot\n'
  cat "$scratch/frontend/node_modules/uplot/LICENSE"
  printf '\n*/\n'
  cat "$scratch/frontend/dist/local-ui/explorer.js"
} > "$assets/explorer.js"
cp "$scratch/frontend/dist/local-ui/"{console,system}-panel.js "$assets/"
cp "$scratch/frontend/node_modules/uplot/LICENSE" "$assets/explorer.LICENSE.txt"
