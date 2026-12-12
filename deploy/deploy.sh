#!/usr/bin/env bash
# Puts one build of the bot live on this server, and puts the previous one
# back if the new one does not come up.
#
# The Deploy workflow calls it over SSH with a key that can run nothing else
# (README, "Automatic deploys") and sends the binary CI built on stdin:
#   ssh root@server "<commit sha> <sha256 of the binary>" < ultra-potuzhniy-bot
# By hand, on the server:
#   /opt/ultra-telegram-bot/deploy.sh <commit sha> <sha256> < ultra-potuzhniy-bot
#
# It lives at /opt/ultra-telegram-bot/deploy.sh, owned by root. Deploys do not
# replace it: a change to this file is copied over by hand.
set -euo pipefail

APP_DIR=/opt/ultra-telegram-bot
SERVICE=ultra-potuzhniy-bot
BINARY=$APP_DIR/ultra-potuzhniy-bot
LOG_DIR=/var/log/ultra-telegram-bot-deploy
MAX_BYTES=$((64 * 1024 * 1024))
# How long a new build has to sign in and start polling
READY_SECONDS=60
# What the bot logs once it polls for messages (src/main.rs)
READY_LINE='running as @'

say() { printf '%s %s\n' "$(date -u +%H:%M:%SZ)" "$*"; }
die() {
  say "FAILED: $*"
  exit 1
}

# Succeeds once the running process has logged READY_LINE and is still the
# same process a few seconds later; a build that crashes is restarted by
# systemd under a new invocation id, which fails the check.
ready() {
  local id i
  for ((i = 0; i < READY_SECONDS; i++)); do
    id=$(systemctl show -p InvocationID --value "$SERVICE")
    # Not a pipe: under pipefail, grep -q stopping early fails journalctl
    if [[ -n $id ]] && grep -qF "$READY_LINE" < <(journalctl -q -o cat "_SYSTEMD_INVOCATION_ID=$id"); then
      sleep 5
      [[ $(systemctl show -p InvocationID --value "$SERVICE") == "$id" ]] &&
        systemctl is-active -q "$SERVICE"
      return
    fi
    sleep 1
  done
  return 1
}

show_log() {
  local id
  id=$(systemctl show -p InvocationID --value "$SERVICE")
  [[ -n $id ]] && journalctl -q -o cat "_SYSTEMD_INVOCATION_ID=$id" | tail -n 15 | sed 's/^/  | /'
}

run() {
  local sha=$1 staged=$2 old
  exec 9>/run/lock/ultra-telegram-bot-deploy.lock
  flock -w 300 9 || die "another deploy has held the lock for 5 minutes"

  old=$(cat "$APP_DIR/REVISION" 2>/dev/null || echo unknown)
  say "deploying ${sha:0:7} (live: ${old:0:7})"

  cp -p "$BINARY" "$BINARY.prev"
  printf '%s\n' "$old" >"$APP_DIR/REVISION.prev"
  install -o root -g root -m 755 "$staged" "$BINARY.new"
  rm -f "$staged"
  mv -f "$BINARY.new" "$BINARY"
  printf '%s\n' "$sha" >"$APP_DIR/REVISION"

  systemctl restart "$SERVICE"
  if ready; then
    say "live: ${sha:0:7}"
    return 0
  fi

  say "${sha:0:7} did not come up within ${READY_SECONDS}s; its log:"
  show_log || true
  say "putting ${old:0:7} back"
  cp -p "$BINARY.prev" "$BINARY.new"
  mv -f "$BINARY.new" "$BINARY"
  cp -p "$APP_DIR/REVISION.prev" "$APP_DIR/REVISION"
  systemctl restart "$SERVICE"
  if ready; then
    die "rolled back to ${old:0:7}"
  fi
  show_log || true
  die "the previous build did not come up either; the server needs a look by hand"
}

# Takes the binary off stdin and checks it, then runs the deploy in its own
# session, so a dropped connection cannot stop it halfway; this side only
# streams its log back.
start() {
  local sha sum extra staged log pid
  # Over SSH both words arrive as one string
  read -r sha sum extra <<<"$*"
  [[ $sha =~ ^[0-9a-f]{40}$ ]] || die "expected a full commit sha, got '${sha:0:80}'"
  [[ $sum =~ ^[0-9a-f]{64}$ ]] || die "expected the binary's sha256 after the commit sha"
  [[ -z $extra ]] || die "expected nothing after the sha256"

  staged=$(mktemp -p /var/tmp ultra-telegram-bot.XXXXXX)
  head -c $((MAX_BYTES + 1)) >"$staged"
  if (($(stat -c %s "$staged") > MAX_BYTES)); then
    rm -f "$staged"
    die "the binary is over $((MAX_BYTES / 1024 / 1024)) MB"
  fi
  if [[ $(sha256sum "$staged" | cut -d' ' -f1) != "$sum" ]]; then
    rm -f "$staged"
    die "the binary that arrived does not match its sha256; nothing changed"
  fi
  if [[ $(head -c 4 "$staged" | od -An -tx1 | tr -d ' \n') != 7f454c46 ]]; then
    rm -f "$staged"
    die "that is not a Linux executable; nothing changed"
  fi

  mkdir -p "$LOG_DIR"
  find "$LOG_DIR" -name '*.log' -mtime +60 -delete
  log="$LOG_DIR/$(date -u +%Y%m%dT%H%M%SZ)-${sha:0:7}.log"
  setsid "$0" --run "$sha" "$staged" >"$log" 2>&1 </dev/null &
  pid=$!
  tail -n +1 -f --pid="$pid" "$log"
  wait "$pid"
}

main() {
  if [[ ${1:-} == --run ]]; then
    run "$2" "$3"
  elif [[ $# -gt 0 ]]; then
    start "$*"
  else
    # Over SSH the forced command gets the words as the client's command
    start "${SSH_ORIGINAL_COMMAND:-}"
  fi
}

main "$@"
