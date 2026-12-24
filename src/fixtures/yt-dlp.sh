#!/bin/sh
# Stands in for yt-dlp in the tests, on a server that YouTube turns away. It
# answers by the address it is given, the last argument.
for address; do :; done
folder=
previous=
for argument; do
    if [ "$previous" = --output ]; then folder=$(dirname "$argument"); fi
    previous=$argument
done

give() {
    printf 'some audio' >"$folder/audio.m4a"
    printf '%s\n' "$1"
}
fail() {
    printf 'ERROR: %s\n' "$1" >&2
    exit 1
}

case $address in
*'watch?v=givenbyyout')
    give '{"track":"Лесник","artist":"Король и Шут","duration":192}'
    ;;
*'watch?v='*)
    fail '[youtube] x: Sign in to confirm you’re not a bot. This helps protect'
    ;;
scsearch*Лесник)
    printf '%s\n' \
        '{"id":"1","title":"Лесник","uploader":"Король и Шут","duration":191.6}' \
        '{"id":"2","title":"Король и Шут - Лесник","uploader":"kish","duration":190}' \
        '{"id":"3","title":"Король и Шут - Лесник (Remix)","uploader":"dj","duration":192}'
    ;;
scsearch*Encrypted)
    printf '%s\n' '{"id":"1","title":"Encrypted","uploader":"Label","duration":192}'
    ;;
scsearch*Unreachable) fail 'Unable to download JSON metadata: HTTP Error 403' ;;
scsearch*) ;;
*/tracks/1) fail '[soundcloud] 1: This video is DRM protected' ;;
*/tracks/2) give '{"title":"Король и Шут - Лесник","uploader":"kish","duration":190.1}' ;;
*) fail "nobody was to ask for $address" ;;
esac
