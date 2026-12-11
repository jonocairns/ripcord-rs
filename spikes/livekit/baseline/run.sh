#!/usr/bin/env bash
# Runs the spike 2 baseline against today's server. The harness borrows the iOS
# fixture's dependencies (vite, Playwright, mediasoup-client, tRPC client).
# Usage: rust/spikes/livekit/baseline/run.sh [out-dir]
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
[ -d apps/ios/node_modules ] || nix develop -c bun install --frozen-lockfile
nix develop -c sh -c 'cd apps/ios && bunx playwright install chromium'
ln -sfn ../../../../apps/ios/node_modules rust/spikes/livekit/baseline/node_modules
OUT=${1:-.amp/in/runs/bun-$(date +%Y%m%d-%H%M%S)} nix develop -c bun rust/spikes/livekit/baseline/run.ts
