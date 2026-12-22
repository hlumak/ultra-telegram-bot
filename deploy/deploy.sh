#!/usr/bin/env bash
# Puts one build live on this server, the bot and the web server of its game,
# and puts the previous one back if the new one does not come up.
#
# The Deploy workflow calls it over SSH with a key that can run nothing else
# (README, "Automatic deploys") and sends what CI built on stdin: a tar of
# exactly ultra-potuzhniy-bot and ultra-uno, or the bot alone.
#   ssh root@server "<commit sha> <sha256 of what is sent>" < build.tar
# By hand, on the server:
#   /opt/ultra-telegram-bot/deploy.sh <commit sha> <sha256> < build.tar
#
# Only the program that changed is replaced and restarted. The web server is
# left out while its service, ultra-uno, is not installed.
#
# It lives at /opt/ultra-telegram-bot/deploy.sh, owned by root. Deploys do not
# replace it: a change to this file is copied over by hand. deploy/test.sh
# tries it out in a container.
set -euo pipefail

BOT=ultra-potuzhniy-bot
UNO=ultra-uno
APP_DIR=/opt/ultra-telegram-bot
# Where each program lives; its systemd service has the same name
declare -A BINARY=([$BOT]=$APP_DIR/$BOT [$UNO]=/opt/ultra-uno/$UNO)
LOG_DIR=/var/log/ultra-telegram-bot-deploy
MAX_BYTES=$((64 * 1024 * 1024))
# How long a new build has to come up
READY_SECONDS=60
# How long it then has to stay up
SETTLE_SECONDS=5
# What the bot logs once it polls for messages (src/main.rs)
READY_LINE='running as @'

# The folder with what was sent; whoever holds it last removes it
STAGED=
clean() { [[ -z $STAGED ]] || rm -rf "$STAGED"; }
trap clean EXIT

say() { printf '%s %s\n' "$(date -u +%H:%M:%SZ)" "$*"; }
die() {
  say "FAILED: $*"
  exit 1
}

installed() { systemctl cat "$1.service" >/dev/null 2>&1; }
invocation() { systemctl show -p InvocationID --value "$1"; }

# Whether this run of a program says it works: the bot in its log, the web
# server at the address it listens on.
works() {
  local name=$1 id=$2 address
  if [[ $name == "$BOT" ]]; then
    # Not a pipe: under pipefail, grep -q stopping early fails journalctl
    grep -qF "$READY_LINE" < <(journalctl -q -o cat "_SYSTEMD_INVOCATION_ID=$id")
  else
    address=$(sed -n 's/^UNO_WEB_ADDR=//p' /opt/ultra-uno/.env 2>/dev/null | tail -n 1)
    curl -fs -m 2 -o /dev/null "http://${address:-127.0.0.1:7200}/health"
  fi
}

# Succeeds once the running process works and is still the same process a few
# seconds later; a build that crashes is restarted by systemd under a new
# invocation id, which fails the check.
ready() {
  local name=$1 id i
  for ((i = 0; i < READY_SECONDS; i++)); do
    id=$(invocation "$name")
    if [[ -n $id ]] && works "$name" "$id"; then
      sleep "$SETTLE_SECONDS"
      [[ $(invocation "$name") == "$id" ]] && systemctl is-active -q "$name"
      return
    fi
    sleep 1
  done
  return 1
}

show_log() {
  local id
  id=$(invocation "$1")
  [[ -n $id ]] && journalctl -q -o cat "_SYSTEMD_INVOCATION_ID=$id" | tail -n 15 | sed 's/^/  | /'
}

# Puts a file in a program's place in one step, so there is always a whole one.
put() {
  install -o root -g root -m 755 "$1" "$2.new"
  mv -f "$2.new" "$2"
}

run() {
  local sha=$1 staged=$2 old name binary failed=
  local -a changed=() restart=()
  STAGED=$staged
  exec 9>/run/lock/ultra-telegram-bot-deploy.lock
  flock -w 300 9 || die "another deploy has held the lock for 5 minutes"

  old=$(cat "$APP_DIR/REVISION" 2>/dev/null || echo unknown)
  say "deploying ${sha:0:7} (live: ${old:0:7})"

  # The game's server first: it is up in no time, the bot has to sign in
  for name in "$UNO" "$BOT"; do
    [[ -e $staged/$name ]] || continue
    if [[ $name == "$UNO" ]] && ! installed "$UNO"; then
      say "$UNO is not installed on this server: left out"
    elif ! cmp -s "$staged/$name" "${BINARY[$name]}"; then
      changed+=("$name")
      restart+=("$name")
    elif [[ $name == "$BOT" ]] && ! systemctl is-active -q "$name"; then
      say "$name is the same, but does not run"
      restart+=("$name")
    else
      say "$name is the same: left running"
    fi
  done

  printf '%s\n' "$old" >"$APP_DIR/REVISION.prev"
  for name in "${changed[@]}"; do
    binary=${BINARY[$name]}
    rm -f "$binary.prev"
    [[ ! -e $binary ]] || cp -p "$binary" "$binary.prev"
    put "$staged/$name" "$binary"
  done
  printf '%s\n' "$sha" >"$APP_DIR/REVISION"

  for name in "${restart[@]}"; do systemctl restart "$name" || true; done
  for name in "${restart[@]}"; do
    if ! ready "$name"; then
      failed=$name
      break
    fi
    say "$name is up"
  done
  if [[ -z $failed ]]; then
    say "live: ${sha:0:7}"
    return 0
  fi

  say "$failed of ${sha:0:7} did not come up within ${READY_SECONDS}s; its log:"
  show_log "$failed" || true
  say "putting ${old:0:7} back"
  cp -p "$APP_DIR/REVISION.prev" "$APP_DIR/REVISION"
  for name in "${changed[@]}"; do
    binary=${BINARY[$name]}
    if [[ -e $binary.prev ]]; then
      put "$binary.prev" "$binary"
    else
      # There was none before: nothing to go back to
      systemctl stop "$name" || true
      rm -f "$binary"
    fi
  done
  failed=
  for name in "${restart[@]}"; do
    [[ ! -e ${BINARY[$name]} ]] || systemctl restart "$name" || true
  done
  for name in "${restart[@]}"; do
    if [[ -e ${BINARY[$name]} ]] && ! ready "$name"; then
      show_log "$name" || true
      failed+=" $name"
    fi
  done
  [[ -z $failed ]] || die "the previous build did not come up either (${failed# }); the server needs a look by hand"
  die "rolled back to ${old:0:7}"
}

is_program() { [[ $(head -c 4 "$1" | od -An -tx1 | tr -d ' \n') == 7f454c46 ]]; }
is_tar() { [[ $(tail -c +258 "$1" | head -c 5) == ustar ]]; }

# Takes the programs out of what was sent, into the folder it lies in. Says
# what is wrong with it otherwise.
unpack() {
  local dir=$1 sent=$1/sent name
  if is_program "$sent"; then
    mv "$sent" "$dir/$BOT"
    return
  fi
  if ! is_tar "$sent"; then
    echo "that is not a Linux executable or a tar of them"
    return 1
  fi
  # A listing has a line per file, which starts with its kind: "-" is a plain one
  if [[ $(tar -tf "$sent" 2>/dev/null | sort | tr '\n' ' ') != "$BOT $UNO " ]] ||
    [[ $(tar -tvf "$sent" 2>/dev/null | cut -c 1 | tr -d '\n') != -- ]]; then
    echo "expected exactly $BOT and $UNO in the archive"
    return 1
  fi
  for name in "$BOT" "$UNO"; do
    # Written by this script, not by tar: a name in the archive decides nothing
    tar -xOf "$sent" "$name" | head -c $((MAX_BYTES + 1)) >"$dir/$name"
    if (($(stat -c %s "$dir/$name") > MAX_BYTES)) || ! is_program "$dir/$name"; then
      echo "$name in the archive is not a Linux executable of a sane size"
      return 1
    fi
  done
  rm -f "$sent"
}

# Takes the build off stdin and checks it, then runs the deploy in its own
# session, so a dropped connection cannot stop it halfway; this side only
# streams its log back.
start() {
  local sha sum extra staged wrong log pid
  # Over SSH both words arrive as one string
  read -r sha sum extra <<<"$*"
  [[ $sha =~ ^[0-9a-f]{40}$ ]] || die "expected a full commit sha, got '${sha:0:80}'"
  [[ $sum =~ ^[0-9a-f]{64}$ ]] || die "expected the sha256 of the build after the commit sha"
  [[ -z $extra ]] || die "expected nothing after the sha256"

  staged=$(mktemp -d -p /var/tmp ultra-telegram-bot.XXXXXX)
  STAGED=$staged
  head -c $((MAX_BYTES + 1)) >"$staged/sent"
  if (($(stat -c %s "$staged/sent") > MAX_BYTES)); then
    die "the build is over $((MAX_BYTES / 1024 / 1024)) MB"
  fi
  if [[ $(sha256sum "$staged/sent" | cut -d' ' -f1) != "$sum" ]]; then
    die "the build that arrived does not match its sha256; nothing changed"
  fi
  wrong=$(unpack "$staged") || die "$wrong; nothing changed"

  mkdir -p "$LOG_DIR"
  find "$LOG_DIR" -name '*.log' -mtime +60 -delete
  log="$LOG_DIR/$(date -u +%Y%m%dT%H%M%SZ)-${sha:0:7}.log"
  setsid "$0" --run "$sha" "$staged" >"$log" 2>&1 </dev/null &
  pid=$!
  STAGED=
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
