#!/usr/bin/env bash
# Tries deploy.sh on a pretend server: real files, real curl, and stand-ins for
# systemctl and journalctl. It writes to /opt and /etc, so it runs only in a
# container made for it:
#   docker run --rm -v "$PWD/deploy:/deploy:ro" debian:trixie-slim bash /deploy/test.sh
set -uo pipefail

[[ -f /.dockerenv ]] || {
  echo "run this in a container, see the top of the file" >&2
  exit 2
}
command -v curl >/dev/null || (apt-get update && apt-get install -y curl) >/dev/null 2>&1

BOT=/opt/ultra-telegram-bot
UNO=/opt/ultra-uno
FAKE=/run/fake
SHA=1111111111111111111111111111111111111111
OLD=0000000000000000000000000000000000000000
failures=0

# A "program" is the first bytes of a Linux executable and a word about how it
# behaves: one with "broken" in it never comes up.
program() { printf '\x7fELF %s\n' "$1"; }

install_stand_ins() {
  cat >/usr/local/bin/systemctl <<'STANDIN'
#!/usr/bin/env bash
FAKE=/run/fake
last=${*: -1}
name=${last%.service}
case $1 in
  is-enabled) [[ -f /etc/systemd/system/$name.service && ! -f $FAKE/$name.disabled ]] ;;
  show) cat "$FAKE/$name.id" 2>/dev/null ;;
  is-active) [[ -f $FAKE/$name.up ]] ;;
  stop | restart)
    [[ $1 == restart && -f $FAKE/$name.stuck ]] && exit 1
    echo "$1 $name" >>"$FAKE/calls"
    rm -f "$FAKE/$name.up"
    if [[ -f $FAKE/$name.pid ]]; then
      kill "$(cat "$FAKE/$name.pid")" 2>/dev/null
      rm -f "$FAKE/$name.pid"
    fi
    [[ $1 == stop ]] && exit 0
    id=$RANDOM$RANDOM
    echo "$id" >"$FAKE/$name.id"
    dir=/opt/ultra-telegram-bot
    [[ $name == ultra-uno ]] && dir=/opt/ultra-uno
    if [[ ! -x $dir/$name ]] || grep -q broken "$dir/$name"; then
      echo "Error: something is wrong" >"$FAKE/log.$id"
      exit 0
    fi
    touch "$FAKE/$name.up"
    if [[ $name == ultra-uno ]]; then
      port=$(sed -n 's/^UNO_WEB_ADDR=.*:\([0-9]*\).*/\1/p' "$dir/.env")
      setsid perl -MIO::Socket::INET -e '
        my $s = IO::Socket::INET->new(LocalAddr => "127.0.0.1", LocalPort => $ARGV[0], Listen => 5, ReuseAddr => 1) or die;
        while (my $c = $s->accept) {
          my $asked = <$c>;
          my $code = $asked =~ m{^GET /health } ? "200 OK" : "404 Not Found";
          print $c "HTTP/1.1 $code\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok";
          close $c;
        }' "${port:-7200}" >/dev/null 2>&1 &
      echo $! >"$FAKE/$name.pid"
    else
      echo "INFO running as @bot" >"$FAKE/log.$id"
    fi
    ;;
  *) echo "systemctl stand-in: $*" >&2 && exit 1 ;;
esac
STANDIN
  cat >/usr/local/bin/journalctl <<'STANDIN'
#!/usr/bin/env bash
last=${*: -1}
cat "/run/fake/log.${last#_SYSTEMD_INVOCATION_ID=}" 2>/dev/null
STANDIN
  # The real ones, unless the disk is "full" for what a case names
  for tool in install mv; do
    cat >"/usr/local/bin/$tool" <<STANDIN
#!/usr/bin/env bash
if [[ -f /run/fake/no-$tool && " \$* " == *" \$(cat /run/fake/no-$tool) "* ]]; then
  echo "$tool: No space left on device" >&2
  exit 1
fi
exec /usr/bin/$tool "\$@"
STANDIN
    chmod +x "/usr/local/bin/$tool"
  done
  chmod +x /usr/local/bin/systemctl /usr/local/bin/journalctl
}

# A server with both programs live, as the last deploy left it.
server() {
  [[ -f $FAKE/ultra-uno.pid ]] && kill "$(cat $FAKE/ultra-uno.pid)" 2>/dev/null
  rm -rf $BOT $UNO $FAKE /var/log/ultra-telegram-bot-deploy /var/tmp/ultra-telegram-bot.*
  mkdir -p $BOT $UNO $FAKE /etc/systemd/system /run/lock
  touch /etc/systemd/system/{ultra-potuzhniy-bot,ultra-uno}.service $UNO/.env
  program "old bot" >$BOT/ultra-potuzhniy-bot
  program "old uno" >$UNO/ultra-uno
  chmod 755 $BOT/ultra-potuzhniy-bot $UNO/ultra-uno
  echo $OLD >$BOT/REVISION
  # The same script, only less patient
  sed 's/^READY_SECONDS=.*/READY_SECONDS=3/; s/^SETTLE_SECONDS=.*/SETTLE_SECONDS=1/' \
    /deploy/deploy.sh >$BOT/deploy.sh
  chmod 700 $BOT/deploy.sh
  systemctl restart ultra-potuzhniy-bot
  systemctl restart ultra-uno
  rm $FAKE/calls
}

# Packs a bot and a web server the way the Deploy workflow does.
pack() {
  local dir
  dir=$(mktemp -d)
  program "$1" >"$dir/ultra-potuzhniy-bot"
  program "$2" >"$dir/ultra-uno"
  tar -C "$dir" -cf /tmp/build ultra-potuzhniy-bot ultra-uno
}

# Sends /tmp/build the way the workflow does; keeps what was said and the outcome.
deploy() {
  local sum
  sum=$(sha256sum /tmp/build | cut -d' ' -f1)
  said=$(SSH_ORIGINAL_COMMAND="$SHA $sum" $BOT/deploy.sh </tmp/build 2>&1)
  outcome=$?
}

check() {
  local what=$1
  shift
  if "$@"; then
    echo "  ok    $what"
  else
    echo "  WRONG $what"
    while IFS= read -r line; do echo "        | $line"; done <<<"$said"
    failures=$((failures + 1))
  fi
}
succeeded() { [[ $outcome == 0 ]]; }
failed() { [[ $outcome != 0 ]]; }
holds() { [[ $(tail -c +6 "$1") == "$2" ]]; }
restarted() { [[ $(sort $FAKE/calls 2>/dev/null | tr '\n' ',') == "$1" ]]; }
revision() { [[ $(cat $BOT/REVISION) == "$1" ]]; }
says() { grep -qF -- "$1" <<<"$said"; }
no_litter() { ! compgen -G '/var/tmp/ultra-telegram-bot.*' >/dev/null && ! compgen -G '/opt/*/*.new' >/dev/null; }
healthy() { curl -fs -o /dev/null http://127.0.0.1:7200/health; }

BOT_FILE=$BOT/ultra-potuzhniy-bot
UNO_FILE=$UNO/ultra-uno
install_stand_ins

echo "both changed"
server; pack "new bot" "new uno"; deploy
check "succeeds" succeeded
check "the new bot is in place" holds $BOT_FILE "new bot"
check "the new web server is in place" holds $UNO_FILE "new uno"
check "both restarted once" restarted "restart ultra-potuzhniy-bot,restart ultra-uno,"
check "the revision is the new one" revision $SHA
check "the web server's file belongs to root and runs" test "$(stat -c '%U %a' $UNO_FILE)" == "root 755"
check "nothing is left behind" no_litter

echo "only the bot changed"
server; pack "new bot" "old uno"; deploy
check "succeeds" succeeded
check "the new bot is in place" holds $BOT_FILE "new bot"
check "games go on: only the bot restarted" restarted "restart ultra-potuzhniy-bot,"

echo "only the web server changed"
server; pack "old bot" "new uno"; deploy
check "succeeds" succeeded
check "the new web server is in place" holds $UNO_FILE "new uno"
check "only the web server restarted" restarted "restart ultra-uno,"
check "the revision is the new one" revision $SHA

echo "nothing changed"
server; pack "old bot" "old uno"; deploy
check "succeeds" succeeded
check "nothing restarted" restarted ""
check "the revision is the new one" revision $SHA

echo "nothing changed, but the bot is down"
server; rm $FAKE/ultra-potuzhniy-bot.up; pack "old bot" "old uno"; deploy
check "succeeds" succeeded
check "the bot is started" restarted "restart ultra-potuzhniy-bot,"

echo "a lone bot, as older deploys sent it"
server; program "new bot" >/tmp/build; deploy
check "succeeds" succeeded
check "the new bot is in place" holds $BOT_FILE "new bot"
check "the web server is left alone" holds $UNO_FILE "old uno"
check "only the bot restarted" restarted "restart ultra-potuzhniy-bot,"

echo "the web server's service is not installed"
server; rm -rf $UNO /etc/systemd/system/ultra-uno.service; pack "new bot" "new uno"; deploy
check "succeeds" succeeded
check "the new bot is in place" holds $BOT_FILE "new bot"
check "only the bot restarted" restarted "restart ultra-potuzhniy-bot,"
check "no web server appears" test ! -e $UNO
check "says so" says "ultra-uno is not installed"

echo "the service is installed and waits for its first program"
server; systemctl stop ultra-uno; rm $FAKE/calls $UNO_FILE; pack "old bot" "new uno"; deploy
check "succeeds" succeeded
check "the web server is in place" holds $UNO_FILE "new uno"
check "it answers" healthy

echo "the first web server does not come up"
server; systemctl stop ultra-uno; rm $FAKE/calls $UNO_FILE; pack "new bot" "broken uno"; deploy
check "fails" failed
check "the old bot is back" holds $BOT_FILE "old bot"
check "the broken program is gone" test ! -e $UNO_FILE
check "its service is stopped" test ! -e $FAKE/ultra-uno.up
check "the revision is the old one" revision $OLD

echo "the web server does not come up"
server; pack "new bot" "broken uno"; deploy
check "fails" failed
check "the old bot is back" holds $BOT_FILE "old bot"
check "the old web server is back" holds $UNO_FILE "old uno"
check "the old web server answers" healthy
check "the revision is the old one" revision $OLD
check "shows its log" says "something is wrong"
check "says what it did" says "rolled back to ${OLD:0:7}"

echo "the bot does not come up"
server; pack "broken bot" "new uno"; deploy
check "fails" failed
check "the old bot is back" holds $BOT_FILE "old bot"
check "the old web server is back" holds $UNO_FILE "old uno"
check "the revision is the old one" revision $OLD

echo "the web server listens on another port"
server; echo 'UNO_WEB_ADDR=127.0.0.1:7300' >$UNO/.env; pack "old bot" "new uno"; deploy
check "succeeds" succeeded
check "the new web server is in place" holds $UNO_FILE "new uno"

echo "the address is in quotes"
server; echo 'UNO_WEB_ADDR="127.0.0.1:7200"' >$UNO/.env; pack "old bot" "new uno"; deploy
check "succeeds" succeeded
check "the new web server is in place" holds $UNO_FILE "new uno"

echo "the web server is switched off"
server; systemctl stop ultra-uno; touch $FAKE/ultra-uno.disabled; rm $FAKE/calls; pack "new bot" "broken uno"; deploy
check "succeeds" succeeded
check "the new bot is in place" holds $BOT_FILE "new bot"
check "the web server is left alone" holds $UNO_FILE "old uno"
check "only the bot restarted" restarted "restart ultra-potuzhniy-bot,"

echo "no room for the second program"
server; echo "$BOT_FILE.new" >$FAKE/no-install; pack "new bot" "new uno"; deploy
check "fails" failed
check "says so" says "FAILED"
check "the old bot stays" holds $BOT_FILE "old bot"
check "the old web server stays" holds $UNO_FILE "old uno"
check "nothing restarted" restarted ""
check "the revision is the old one" revision $OLD
check "nothing is left behind" no_litter
rm $FAKE/no-install; deploy
check "the next try brings both" restarted "restart ultra-potuzhniy-bot,restart ultra-uno,"

echo "the second program cannot be put in place"
server; echo "$BOT_FILE.new" >$FAKE/no-mv; pack "new bot" "new uno"; deploy
check "fails" failed
check "the old bot stays" holds $BOT_FILE "old bot"
check "the old web server is back" holds $UNO_FILE "old uno"
check "the old web server answers" healthy
check "the revision is the old one" revision $OLD
check "says what it did" says "rolled back to ${OLD:0:7}"
check "nothing is left behind" no_litter

echo "a restart that does not happen"
server; touch $FAKE/ultra-potuzhniy-bot.stuck; pack "new bot" "old uno"; deploy
check "is not taken for a new bot" failed
check "the old bot is back" holds $BOT_FILE "old bot"
check "the revision is the old one" revision $OLD

refused() {
  check "fails" failed
  check "says why" says "$1"
  check "nothing changed" holds $BOT_FILE "old bot"
  check "nothing restarted" restarted ""
  check "the revision is the old one" revision $OLD
  check "nothing is left behind" no_litter
}
work=$(mktemp -d)
program "new bot" >"$work/ultra-potuzhniy-bot"
program "new uno" >"$work/ultra-uno"

echo "a foreign file in the archive"
server; program "x" >"$work/extra"; tar -C "$work" -cf /tmp/build ultra-potuzhniy-bot ultra-uno extra; deploy
refused "expected exactly"

echo "a file that is not beside the others"
server; tar -C "$work" -P --transform 's|extra|../../etc/cron.d/extra|' -cf /tmp/build ultra-potuzhniy-bot ultra-uno extra; deploy
refused "expected exactly"

echo "a program twice"
server; tar -C "$work" -cf /tmp/build ultra-potuzhniy-bot ultra-uno; tar -C "$work" -rf /tmp/build ultra-uno; deploy
refused "expected exactly"

echo "a link in place of a program"
server; mkdir "$work/links"; ln -s /etc/shadow "$work/links/ultra-uno"; cp "$work/ultra-potuzhniy-bot" "$work/links"
tar -C "$work/links" -cf /tmp/build ultra-potuzhniy-bot ultra-uno; deploy
refused "expected exactly"

echo "a script in place of a program"
server; mkdir "$work/text"; echo '#!/bin/sh' >"$work/text/ultra-uno"; cp "$work/ultra-potuzhniy-bot" "$work/text"
tar -C "$work/text" -cf /tmp/build ultra-potuzhniy-bot ultra-uno; deploy
refused "not a Linux executable"

echo "neither a program nor an archive"
server; echo "hello" >/tmp/build; deploy
refused "not a Linux executable"

echo "damaged on the way"
server; pack "new bot" "new uno"
said=$($BOT/deploy.sh $SHA "$(printf 'x' | sha256sum | cut -d' ' -f1)" </tmp/build 2>&1); outcome=$?
refused "does not match its sha256"

echo
if ((failures)); then
  echo "$failures checks went wrong"
  exit 1
fi
echo "all is well"
