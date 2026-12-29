#!/bin/sh
# Stands in for every backend CLI in tests/mcp_bridge.rs.
#
# It tells which CLI to imitate from its arguments, and FAKE_MODE picks what
# happens. With FAKE_LOG set to a directory, it records how it was called.
set -eu

cli=unknown
prompt_file=
previous=
for arg in "$@"; do
  case $arg in
    exec) cli=codex ;;
    --hidethinking) cli=ollama ;;
    stream-json) cli=claude ;;
    streaming-messages-json) cli=grok ;;
    json) [ "$previous" = --output-format ] && cli=gemini ;;
  esac
  [ "$previous" = --prompt-file ] && prompt_file=$arg
  previous=$arg
done

if [ -n "${FAKE_LOG:-}" ]; then
  printf '%s\n' "$*" >>"$FAKE_LOG/args"
  printf '%s %s\n' "${GREAT_BRIDGE_DEPTH:-unset}" "$PWD" >>"$FAKE_LOG/env"
fi

# Print $1, which must need no JSON escaping, the way this CLI does.
answer() {
  case $cli in
    codex)
      echo '{"type":"thread.started","thread_id":"session-1"}'
      printf '{"type":"item.completed","item":{"id":"i","type":"agent_message","text":"%s"}}\n' "$1"
      echo '{"type":"turn.completed","usage":{"input_tokens":10,"cached_input_tokens":4,"output_tokens":2}}'
      ;;
    claude | grok)
      echo '{"type":"system","subtype":"init","session_id":"session-1","model":"model-1"}'
      printf '{"type":"result","subtype":"success","is_error":false,"result":"%s","session_id":"session-1","usage":{"input_tokens":6,"cache_read_input_tokens":4,"output_tokens":2}}\n' "$1"
      ;;
    gemini)
      printf '{"session_id":"session-1","response":"%s","stats":{"models":{"model-1":{"tokens":{"prompt":10,"cached":4,"candidates":2}}}}}\n' "$1"
      ;;
    *) printf '%s\n' "$1" ;;
  esac
}

case ${FAKE_MODE:-echo} in
  echo)
    if [ -n "$prompt_file" ]; then
      bytes=$(wc -c <"$prompt_file")
    else
      bytes=$(wc -c)
    fi
    answer "got $((bytes)) bytes"
    ;;
  long)
    answer "$(awk 'BEGIN { for (i = 0; i < 10000; i++) printf "%09d;", i }')"
    ;;
  fail)
    echo '{"type":"thread.started","thread_id":"session-1"}'
    echo '{"type":"turn.failed","error":{"message":"the model is overloaded"}}'
    exit "${FAKE_EXIT:-1}"
    ;;
  ignore-input)
    echo 'bad configuration' >&2
    exit 3
    ;;
  hang)
    sleep 300 &
    echo "$$ $!" >"$FAKE_LOG/pids.tmp"
    mv "$FAKE_LOG/pids.tmp" "$FAKE_LOG/pids"
    wait
    ;;
  hang-stubborn)
    # Neither process reacts to SIGTERM.
    trap '' TERM
    sleep 300 &
    echo "$$ $!" >"$FAKE_LOG/pids.tmp"
    mv "$FAKE_LOG/pids.tmp" "$FAKE_LOG/pids"
    wait
    ;;
  flood)
    # Far more output than the bridge keeps, with the answer at the end.
    echo '{"type":"thread.started","thread_id":"session-1"}'
    head -c 30000000 /dev/zero | tr '\0' 'x' | fold -w 1000
    echo
    answer "the end"
    ;;
  nested)
    # Start a bridge the way Codex does: without the environment variable.
    tools=$(printf '%s\n' "$FAKE_REQUESTS" |
      env -i PATH="$PATH" HOME="$HOME" GREAT_CODEX_CLI="$0" "$FAKE_BRIDGE" mcp-bridge --preset full 2>/dev/null |
      grep -c '"name":"prompt"' || true)
    answer "nested bridge offers $tools prompt tools"
    ;;
esac
