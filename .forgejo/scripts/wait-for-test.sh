#!/bin/sh
set -eu

[ -n "${TOKEN:-}" ] || { echo "TOKEN is required"; exit 1; }

api=$1
repo=$2
sha=$3
deadline=$(( $(date +%s) + 2400 ))
missing=0

# Both halves of the gate must be green: `test / lint` and `test / test`.
# Requiring only one would let a lint failure publish, which is what the
# single gate job used to prevent.
context_state() {
  curl -fsS -H "Authorization: token $TOKEN" \
    "$api/api/v1/repos/$repo/commits/$sha/status" |
    tr '}' '\n' |
    grep -F "\"context\":\"$1\"" |
    sed -n 's/.*"status":"\([a-z]*\)".*/\1/p' |
    head -1
}

while [ "$(date +%s)" -lt "$deadline" ]; do
  lint=$(context_state "test / lint" || true)
  tst=$(context_state "test / test" || true)
  case "$lint:$tst" in
    success:success) exit 0 ;;
    failure:*|error:*|*:failure|*:error) echo "the test gate failed (lint=$lint test=$tst)"; exit 1 ;;
    :*|*:)
      missing=$((missing + 1))
      [ "$missing" -lt 8 ] || { echo "no test status for $sha (lint=${lint:-absent} test=${tst:-absent})"; exit 1; }
      ;;
    *) missing=0 ;;
  esac
  sleep 15
done

echo "timed out waiting for the test gate"
exit 1
