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
#
# Forgejo's context carries the event suffix: `test / test (push)`,
# `test / lint (push)`, `... (pull_request)`. Match the WHOLE context (name,
# space, parenthesised event) and require exactly one entry — a prefix match
# would accept `test / test-success` or a future rollup job.
#
# Return codes: 0 -> status printed, 1 -> context absent, 3 -> transport error,
# 4 -> ambiguous (more than one entry for the context).
context_state() {
  ctx=$1
  resp=$(mktemp)
  if ! curl -fsS -H "Authorization: token $TOKEN" \
      "$api/api/v1/repos/$repo/commits/$sha/status" -o "$resp"; then
    rm -f "$resp"
    return 3
  fi
  vals=$(tr '}' '\n' < "$resp" |
    grep -E "\"context\":\"$ctx \\([a-z_]+\\)\"" |
    sed -n 's/.*"status":"\([a-z]*\)".*/\1/p' || true)
  rm -f "$resp"
  n=$(printf '%s' "$vals" | grep -c . || true)
  if [ "$n" -eq 0 ]; then return 1; fi
  if [ "$n" -ne 1 ]; then return 4; fi
  printf '%s' "$vals"
}

while [ "$(date +%s)" -lt "$deadline" ]; do
  lrc=0; lint=$(context_state "test / lint") || lrc=$?
  trc=0; tst=$(context_state "test / test") || trc=$?
  if [ "$lrc" -eq 3 ] || [ "$trc" -eq 3 ]; then
    echo "could not read commit status for $sha (curl failed)"
    missing=$((missing + 1))
  elif [ "$lrc" -eq 4 ] || [ "$trc" -eq 4 ]; then
    echo "ambiguous commit status for $sha (more than one entry for a gate context)"
    exit 1
  elif [ "$lrc" -eq 0 ] && [ "$trc" -eq 0 ]; then
    case "$lint:$tst" in
      success:success) exit 0 ;;
      failure:*|error:*|*:failure|*:error) echo "the test gate failed (lint=$lint test=$tst)"; exit 1 ;;
      *) missing=0 ;;
    esac
  else
    missing=$((missing + 1))
  fi
  [ "$missing" -lt 8 ] || {
    if [ "$lrc" -eq 3 ] || [ "$trc" -eq 3 ]; then
      echo "could not read commit status for $sha (curl failed)"
    else
      echo "no test status for $sha (lint=${lint:-absent} test=${tst:-absent})"
    fi
    exit 1
  }
  sleep 15
done

echo "timed out waiting for the test gate"
exit 1
