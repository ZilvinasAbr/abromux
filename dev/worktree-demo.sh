#!/usr/bin/env bash
# Launch AbroMux Nightly worktree wired to local GitLab (:8929) + Jira Digital Twin (:8931)
# without touching ~/.config/abromux/config.json or macOS Keychain.
set -euo pipefail

CFG_ROOT="${TMPDIR:-/tmp}/abromux-worktree-demo-xdg"
mkdir -p "$CFG_ROOT/abromux"
cat > "$CFG_ROOT/abromux/config.json" <<'JSON'
{
  "gitlab": {
    "enabled": true,
    "host": "http://localhost:8929",
    "polling": "high"
  },
  "jira": {
    "host": "http://localhost:8931",
    "provider": "rest",
    "polling": "high"
  }
}
JSON

export XDG_CONFIG_HOME="$CFG_ROOT"
export ABROMUX_GITLAB_TOKEN="${ABROMUX_GITLAB_TOKEN:-glpat-abromux-dev-bob-token}"
export ABROMUX_GITLAB_NO_KEYCHAIN=1
export ABROMUX_JIRA_NO_KEYCHAIN=1
export ABROMUX_JIRA_HOST="http://localhost:8931"
export ABROMUX_JIRA_PROVIDER="rest"

APP="/Applications/AbroMux Nightly worktree.app"
BIN="$APP/Contents/MacOS/abromux"
if [ ! -x "$BIN" ]; then
  echo "Missing $BIN — run scripts/nightly.sh --name worktree first" >&2
  exit 1
fi

if pgrep -qf "$BIN"; then
  echo "Stopping existing AbroMux Nightly worktree…"
  abromux-nightly-worktree rpc debug.input '{"steps":"quit"}' >/dev/null 2>&1 || pkill -f "$BIN" || true
  sleep 0.5
fi

LOG="${TMPDIR:-/tmp}/abromux-worktree-demo.log"
nohup "$BIN" >"$LOG" 2>&1 &
disown || true
echo "Launched $APP (log: $LOG, XDG_CONFIG_HOME=$CFG_ROOT)"
