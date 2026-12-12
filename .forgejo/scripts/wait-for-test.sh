#!/bin/sh
set -eu

[ -n "${TOKEN:-}" ] || { echo "TOKEN is required"; exit 1; }

api=$1
repo=$2
sha=$3
deadline=$(( $(date +%s) + 2400 ))
missing=0

test_state() {
  curl -fsS -H "Authorization: token $TOKEN" \
    "$api/api/v1/repos/$repo/commits/$sha/status" |
    tr '}' '\n' |
    grep -E '"context":"test / test( \(|")' |
    sed -n 's/.*"status":"\([a-z]*\)".*/\1/p' |
    head -1
}

while [ "$(date +%s)" -lt "$deadline" ]; do
  case "$(test_state)" in
    success) exit 0 ;;
    failure|error) echo "the test gate failed"; exit 1 ;;
    "") missing=$((missing + 1)); [ "$missing" -lt 8 ] || { echo "no test status for $sha"; exit 1; } ;;
    *) missing=0 ;;
  esac
  sleep 15
done

echo "timed out waiting for the test gate"
exit 1
