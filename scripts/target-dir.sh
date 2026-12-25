# Sourced from the repo root by the check and e2e scripts. Sets
# CARGO_TARGET_DIR and stops before a build that would mislead or fill a disk.

# One target dir per checkout: worktrees of this workspace share artifact
# names, so a shared dir makes one worktree build against another's sources.
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$HOME/.cache/rc-target/$(basename "$PWD")}"
mkdir -p "$CARGO_TARGET_DIR"
if [ "$(cat "$CARGO_TARGET_DIR/.checkout" 2>/dev/null || echo "$PWD")" != "$PWD" ]; then
  echo "$CARGO_TARGET_DIR belongs to $(cat "$CARGO_TARGET_DIR/.checkout"). Unset CARGO_TARGET_DIR, or delete that directory if its checkout is gone." >&2
  exit 1
fi
echo "$PWD" >"$CARGO_TARGET_DIR/.checkout"

# Hosted runners start with less and are thrown away.
free_gb=$(($(df -Pk "$CARGO_TARGET_DIR" | awk 'NR == 2 { print $4 }') / 1048576))
if [ -z "${CI:-}" ] && [ "$free_gb" -lt 15 ]; then
  echo "Only $free_gb GB free for $CARGO_TARGET_DIR; a build needs 15 GB. Free some space first." >&2
  exit 1
fi
