#!/bin/sh
# Run only in the disposable container fixture documented in the assessment.
set -eu
[ "$(stat -f -c %T /bounded)" = tmpfs ]
test "$(id -u)" != 0
test "$(df -Pk /bounded | awk 'NR==2{print $2}')" -le 16384
tmp=$(mktemp -d)
limited=$(mktemp -d /bounded/test.XXXXXX)
case "$1" in
  client) state="$limited/state"; vault="$tmp/vault" ;;
  repository) state="$tmp/state"; vault="$limited/vault" ;;
  *) exit 2 ;;
esac
mkdir -p "$tmp/work/data" "$tmp/out"
echo old > "$tmp/work/data/value"
/vault init-indexed "$vault"
/vault workspace-add "$vault" ws "$tmp/work" 1
/vault project-add "$vault" ws project inherit data
/vault bind "$vault" "$tmp/work" project "$state"
/vault sync "$state" > "$tmp/first"
old=$(sed -n 's/^.*"revision":"\([0-9a-f]*\)".*$/\1/p' "$tmp/first")
test -n "$old"
echo new > "$tmp/work/data/value"
if dd if=/dev/zero of="$limited/filler" bs=65536 2>"$tmp/fill-error"; then exit 1; fi
if /vault sync "$state" >"$tmp/result" 2>"$tmp/error"; then exit 1; fi
grep -i 'No space left on device' "$tmp/error"
/vault verify "$vault" "$old"
test "$(cat "$tmp/work/data/value")" = new
truncate -s 0 "$limited/filler"
/vault recover "$state"
/vault sync "$state"
restored=$(/vault restore "$vault" "$old" "$tmp/out")
test "$(cat "$restored/data/value")" = old
