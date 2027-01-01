#!/bin/sh
set -eu
cd "$(dirname "$0")/../.."

mode=${1:-test}
case "$mode" in
  lint|test) ;;
  *) echo "usage: $0 lint|test" >&2; exit 2 ;;
esac

builder_image() {
  base=$(docker buildx imagetools inspect rust:1-bookworm --format '{{.Manifest.Digest}}' 2>/dev/null || true)
  if [ -z "$base" ]; then return 0; fi
  tag=$({ cat Cargo.toml Cargo.lock Dockerfile.gate-builder .forgejo/scripts/gate.sh .forgejo/workflows/gate-builder.yml; printf '%s' "$base"; } | sha256sum | cut -c1-8)
  ref="harbor.vn.linuxguru.net/library/ellmephant-gate-builder:gate-$tag"
  if docker buildx imagetools inspect "$ref" >/dev/null 2>&1; then printf '%s' "$ref"; fi
}

create_job() {
  kubectl create -f - -o jsonpath='{.metadata.name}' <<YAML
apiVersion: batch/v1
kind: Job
metadata:
  generateName: gate-${mode}-
  namespace: ci-builds
spec:
  backoffLimit: 0
  activeDeadlineSeconds: 1800
  ttlSecondsAfterFinished: 600
  template:
    spec:
      restartPolicy: Never
      containers:
        - name: gate
          image: "${image}"
          command: ["/bin/sh", "-c", 'eval "\$GATE_SCRIPT"']
          env:
            - { name: MODE,       value: "${mode}" }
            - { name: REPO_URL,   value: "https://git.vn.linuxguru.net/${REPO}.git" }
            - { name: GIT_REF,    value: "${SHA}" }
            - { name: CARGO_PROFILE_DEV_DEBUG,  value: "0" }
            - { name: CARGO_PROFILE_TEST_DEBUG, value: "0" }
            - { name: CARGO_INCREMENTAL,        value: "0" }
            - name: GATE_SCRIPT
              value: |
                set -eu
                mkdir -p /src
                git clone --quiet "\$REPO_URL" /tmp/repo
                git -C /tmp/repo fetch --quiet --depth 1 origin "\$GIT_REF"
                git -C /tmp/repo checkout --quiet FETCH_HEAD
                cp -a /tmp/repo/. /src/
                cd /src
                if [ "\$MODE" = lint ]; then rustup component add rustfmt clippy; fi
                if [ -d benches ]; then find src tests benches -type f -exec touch {} +; else find src tests -type f -exec touch {} +; fi
                cargo fetch --locked
                if [ "\$MODE" = lint ]; then
                  cargo fmt --all --check
                  cargo clippy --all-targets --all-features -- -D warnings
                else
                  cargo test --locked
                  cargo test --locked --no-default-features
                fi
          resources:
            requests: { cpu: "2", memory: 2Gi }
            limits:   { cpu: "4", memory: 8Gi }
YAML
}

job_state() {
  succ=$(kubectl -n ci-builds get "job/$1" -o jsonpath='{.status.succeeded}' 2>/dev/null || true)
  if [ "${succ:-0}" -ge 1 ] 2>/dev/null; then echo complete; return; fi
  fail=$(kubectl -n ci-builds get "job/$1" -o jsonpath='{.status.failed}' 2>/dev/null || true)
  if [ "${fail:-0}" -ge 1 ] 2>/dev/null; then echo failed; return; fi
  kubectl -n ci-builds get "job/$1" >/dev/null 2>&1 || echo gone
}

wait_for_job() {
  for _ in $(seq 1 360); do
    state=$(job_state "$1")
    if [ -n "$state" ]; then echo "$state"; return; fi
    sleep 5
  done
  echo timed-out
}

relay() {
  if [ "$1" = complete ]; then
    kubectl -n ci-builds logs "job/$2" --tail=-1 || true
  else
    echo "build $1:"
    kubectl -n ci-builds logs "job/$2" --tail=200 || true
  fi
  kubectl -n ci-builds delete "job/$2" --ignore-not-found || true
}

builder=$(builder_image)
echo "gate image: ${builder:-rust:1-bookworm (no dependency image)}"
image=${builder:-rust:1-bookworm}

job=$(create_job)
echo "build job: $job"
state=$(wait_for_job "$job")
relay "$state" "$job"
[ "$state" = complete ]
