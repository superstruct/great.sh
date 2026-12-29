#!/usr/bin/env bash
# update-state.sh -- records which subagents are running, for `great statusline`.
#
# Claude Code hook handler: reads the event JSON on stdin and maintains
#   ${XDG_STATE_HOME:-$HOME/.local/state}/great/loop/<session_id>/state.json
# `great statusline` resolves the same path; change both together.
#
# It must never disturb a session: every path exits 0 and prints nothing.
# Requires jq. Without it no state is written and the statusline shows no agents.

exec >/dev/null 2>&1
umask 077
export LC_ALL=C

command -v jq || exit 0

# One line per field, so that an empty field keeps its position.
{
  IFS= read -r SESSION_ID
  IFS= read -r EVENT
  IFS= read -r AGENT_ID
  IFS= read -r AGENT_TYPE
  IFS= read -r IN_FLIGHT
} < <(jq -r '
  def field: if type == "string" then gsub("[\n\r]"; " ") else "" end;
  (.session_id | field),
  (.hook_event_name | field),
  (.agent_id | field),
  (.agent_type | field),
  (.background_tasks | if type == "array" then length else "unknown" end)
')

# The session id becomes a directory name.
[[ "$SESSION_ID" =~ ^[A-Za-z0-9_-][A-Za-z0-9._-]*$ && ${#SESSION_ID} -le 200 ]] || exit 0

case "$EVENT" in
  SubagentStart)
    # Internal agents (prompt suggestions, side questions) have no type.
    [[ -n "$AGENT_ID" && -n "$AGENT_TYPE" ]] || exit 0
    ;;
  SubagentStop | TeammateIdle)
    # Older versions omit agent_id on TeammateIdle. The name alone cannot be
    # matched to a started agent, and guessing would count it twice.
    [[ -n "$AGENT_ID" ]] || exit 0
    ;;
  Stop)
    # With nothing in flight, an agent still marked running was interrupted.
    [[ "$IN_FLIGHT" == 0 ]] || exit 0
    ;;
  SessionEnd) ;;
  *) exit 0 ;;
esac

# --- Resolve the state directory (XDG ignores relative values) ---
case "${XDG_STATE_HOME:-}" in
  /*) BASE_DIR="$XDG_STATE_HOME/great/loop" ;;
  *)
    [[ "${HOME:-}" == /* ]] || exit 0
    BASE_DIR="$HOME/.local/state/great/loop"
    ;;
esac
SESSION_DIR="$BASE_DIR/$SESSION_ID"
STATE_FILE="$SESSION_DIR/state.json"

# A real directory that we own, not a link planted by someone else.
is_own_dir() { [[ -d "$1" && ! -L "$1" && -O "$1" ]]; }

if [[ "$EVENT" == SubagentStart ]]; then
  mkdir -p "$SESSION_DIR"
  is_own_dir "$BASE_DIR" && is_own_dir "$SESSION_DIR" || exit 0
  chmod 700 "$BASE_DIR" "$SESSION_DIR" || exit 0
else
  # Only a start creates state; there is nothing to update before one.
  is_own_dir "$BASE_DIR" && is_own_dir "$SESSION_DIR" || exit 0
fi

if [[ "$EVENT" == SessionEnd ]]; then
  rm -rf -- "$SESSION_DIR"
  exit 0
fi

# --- Serialize writers: agents start and stop in parallel ---
TMP_FILE="$SESSION_DIR/state.json.$$"
LOCK_DIR=""
trap 'rm -f -- "$TMP_FILE"; [[ -z "$LOCK_DIR" ]] || rmdir -- "$LOCK_DIR"' EXIT

if command -v flock; then
  # After 5 s, drop this update rather than overwrite another writer's.
  exec 9>"$SESSION_DIR/.lock" || exit 0
  flock -w 5 9 || exit 0
else
  # macOS has no flock. mkdir is atomic; the lock is held for milliseconds, so
  # one that outlives 5 s was abandoned: clear it for the next event.
  tries=0
  until mkdir "$SESSION_DIR/.lock.d"; do
    tries=$((tries + 1))
    if ((tries >= 100)); then
      rmdir "$SESSION_DIR/.lock.d"
      exit 0
    fi
    sleep 0.05
  done
  LOCK_DIR="$SESSION_DIR/.lock.d"
fi

NOW="$(date +%s)"
if ! jq -e '.agents | type == "array"' "$STATE_FILE"; then
  [[ "$EVENT" == SubagentStart ]] || exit 0
  jq -n --arg id "$SESSION_ID" --argjson now "$NOW" \
    '{loop_id: $id, started_at: $now, agents: []}' >"$TMP_FILE" || exit 0
  mv -f -- "$TMP_FILE" "$STATE_FILE" || exit 0
fi

# Agents are keyed by agent_id throughout. Only SubagentStart adds one, so a
# stop for an internal agent that never started leaves the count alone.
jq --arg event "$EVENT" --arg key "$AGENT_ID" --argjson now "$NOW" '
  def set(status): .status = status | .updated_at = $now;
  if $event == "SubagentStart" then
    if any(.agents[]; .name == $key) then
      (.agents[] | select(.name == $key)) |= set("running")
    else
      .agents += [
        {id: ((.agents | map(.id) | max // 0) + 1), name: $key} | set("running")
      ]
    end
  elif $event == "SubagentStop" then
    (.agents[] | select(.name == $key)) |= set("done")
  elif $event == "TeammateIdle" then
    (.agents[] | select(.name == $key)) |= set("idle")
  else
    (.agents[] | select(.status == "running")) |= set("done")
  end
' "$STATE_FILE" >"$TMP_FILE" && mv -f -- "$TMP_FILE" "$STATE_FILE"

exit 0
