# Sourced from the repo root. Linux CI builds once and gives both runners
# the same executables. Local runs build from the current checkout as usual.
source scripts/target-dir.sh
bin="$CARGO_TARGET_DIR/debug"
if [ "${RIPCORD_E2E_PREBUILT:-}" = 1 ]; then
  for exe in ripcord-server ripcord-e2e ripcord-voice-peer; do
    [ -x "$bin/$exe" ] || { echo "Missing executable: $bin/$exe" >&2; exit 1; }
  done
else
  cargo build --locked --features ripcord-client/test-loopback --bin ripcord-server --bin ripcord-e2e --bin ripcord-voice-peer
fi
