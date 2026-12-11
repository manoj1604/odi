#!/bin/bash
# An ODI as a folder: odi unpack turns app.odi into a real folder (a plain cd
# goes in, in any shell, with nothing set up), odi pack turns it back with the
# same digest and signatures; commands take the folder; nothing is lost.
#   tests/folder.sh [ODI]      (default: target/debug/odi)
set -uo pipefail
cd "$(dirname "$0")/.."
ODI=$(cd "$(dirname "${1:-target/debug/odi}")" && pwd)/$(basename "${1:-target/debug/odi}")
W=$(mktemp -d)
trap 'chmod -R u+w "$W" 2>/dev/null; rm -rf "$W"' EXIT
export ODI_HOME=$W/home ODI_CACHE=$W/cache ODI_REGISTRY=http://127.0.0.1:9
export PATH="$(dirname "$ODI"):$PATH"
fails=0
ok() { echo "ok   $*"; }
bad() { echo "FAIL $*"; fails=$((fails + 1)); }
check() { if [ "$2" = "$3" ]; then ok "$1"; else bad "$1 (got: $2, wanted: $3)"; fi; }
digest() { odi inspect "$1" | sed -n 's/^  digest *//p'; }

# A small site, signed, in a folder with a space in its name.
mkdir -p "$W/src/assets" "$W/my files"
echo '<h1>hi</h1>' > "$W/src/index.html"; echo a > "$W/src/assets/a.txt"
ln -s assets/a.txt "$W/src/link.txt"
echo '{"name": "site", "type": "static"}' > "$W/src/odi.json"
(cd "$W/src" && odi build -o "$W/my files/site.odi" >/dev/null 2>&1) || { echo "FAIL: building the test file"; exit 1; }
odi key new >/dev/null 2>&1; odi sign "$W/my files/site.odi" >/dev/null || bad "signing"
cd "$W/my files"
d0=$(digest site.odi)

odi unpack site.odi >/dev/null && [ -d site.odi ] && ok "unpack: the file is a folder now" || bad "unpack"
for sh in zsh bash sh fish; do
  command -v $sh >/dev/null || { echo "skip $sh (not here)"; continue; }
  case $sh in fish) got=$($sh --no-config -c 'cd site.odi/static; and cat index.html; and cd ../..; and pwd -P');;
              *) got=$($sh -c 'cd site.odi/static && cat index.html && cd ../.. && pwd -P');; esac
  check "$sh: a plain cd goes in, and back out" "$got" "<h1>hi</h1>
$(pwd -P)"
done
[ -L site.odi/static/link.txt ] && ok "links stay links" || bad "a link"
[ -f site.odi/odi.signatures.json ] && ok "its signatures are kept" || bad "signatures"
check "inspect takes the folder" "$(digest site.odi)" "$d0"
odi verify site.odi >/dev/null && ok "verify takes the folder" || bad "verify on the folder"
out=$(odi unpack site.odi 2>&1); printf '%s\n' "$out" | grep -q "already a folder" && ok "unpacking a folder says so" || bad "unpack twice ($out)"

touch site.odi/notes.txt
out=$(odi pack site.odi 2>&1); printf '%s\n' "$out" | grep -q "notes.txt isn't part of an ODI" && [ -d site.odi ] && ok "pack refuses what it would lose" || bad "pack with a stray file ($out)"
rm site.odi/notes.txt

odi pack site.odi >/dev/null && [ -f site.odi ] && ok "pack: one file again" || bad "pack"
check "the same digest" "$(digest site.odi)" "$d0"
odi verify site.odi | grep -q "^signed by" && ok "the same signature" || bad "the signature went"
ls -A | grep -q -- "-[0-9]*$" && bad "work files left ($(ls -A))" || ok "no work files left"

odi unpack site.odi >/dev/null; echo '<h1>changed</h1>' > site.odi/static/index.html
out=$(odi pack site.odi 2>&1)
[ "$(digest site.odi)" != "$d0" ] && ok "a change: a new digest" || bad "a change kept the digest"
printf '%s\n' "$out" | grep -q "no longer match" && ok "a change: its old signature is left out, said" || bad "signature note ($out)"

# A new build where the file was unpacked stays a folder.
odi unpack site.odi >/dev/null
(cd "$W/src" && odi build -o "$W/my files/site.odi" >/dev/null 2>&1)
[ -d site.odi ] && check "a rebuild stays a folder" "$(cat site.odi/static/index.html)" "<h1>hi</h1>" || bad "a rebuild made a file"

echo
[ $fails -eq 0 ] && echo "folder: ok" || { echo "folder: $fails failed"; exit 1; }
