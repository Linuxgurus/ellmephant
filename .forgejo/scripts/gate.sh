#!/bin/sh
set -eu
cd "$(dirname "$0")/../.."

mode=${1:-test}
case "$mode" in
  image|lint|test) ;;
  *) echo "usage: $0 image|lint|test" >&2; exit 2 ;;
esac

registry=harbor.vn.linuxguru.net
temp_image="$registry/library/ellmephant-gate:gate-${SHA}"

builder_image() {
  base=$(docker buildx imagetools inspect rust:1-bookworm --format '{{.Manifest.Digest}}' 2>/dev/null || true)
  if [ -z "$base" ]; then return 0; fi
  tag=$({ cat Cargo.toml Cargo.lock Dockerfile.gate-builder Dockerfile.gate .forgejo/workflows/gate-builder.yml; printf '%s' "$base"; } | sha256sum | cut -c1-8)
  ref="$registry/library/ellmephant-gate-builder:gate-$tag"
  if docker buildx imagetools inspect "$ref" >/dev/null 2>&1; then printf '%s' "$ref"; fi
}

create_job() {
  if [ "$mode" = image ]; then
    kubectl create -f - -o jsonpath='{.metadata.name}' <<YAML
apiVersion: batch/v1
kind: Job
metadata:
  generateName: gate-image-
  namespace: ci-builds
spec:
  backoffLimit: 0
  activeDeadlineSeconds: 1800
  ttlSecondsAfterFinished: 600
  template:
    spec:
      restartPolicy: Never
      containers:
        - name: build
          image: "$registry/library/ci-base:0.4.1"
          command: ["/harness/build.sh"]
          securityContext:
            privileged: true
          env:
            - { name: REPO_URL,   value: "https://git.vn.linuxguru.net/${REPO}.git" }
            - { name: GIT_REF,    value: "${SHA}" }
            - { name: DOCKERFILE, value: "Dockerfile.gate" }
            - { name: IMAGE,      value: "${temp_image}" }
            - { name: BUILDER,    value: "${builder}" }
            - { name: PUSH,       value: "1" }
            - { name: REG_USER, valueFrom: { secretKeyRef: { name: ci-registry, key: username } } }
            - { name: REG_PASS, valueFrom: { secretKeyRef: { name: ci-registry, key: password } } }
          resources:
            requests: { cpu: "2", memory: 2Gi }
            limits:   { cpu: "4", memory: 8Gi }
YAML
    return
  fi

  if [ "$mode" = lint ]; then
    cmd="cd /src && cargo fmt --all --check && cargo clippy --all-targets --all-features -- -D warnings"
  else
    cmd="cd /src && cargo test --locked && cargo test --locked --no-default-features"
  fi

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
          image: "${temp_image}"
          command: ["/bin/sh", "-c", "${cmd}"]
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

if [ "$mode" = image ]; then
  builder=$(builder_image)
  echo "gate base image: ${builder:-rust:1-bookworm (no dependency image)}"
  builder=${builder:-rust:1-bookworm}
fi

job=$(create_job)
echo "build job: $job"
state=$(wait_for_job "$job")
relay "$state" "$job"
[ "$state" = complete ]
