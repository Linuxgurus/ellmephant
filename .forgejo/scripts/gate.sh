#!/bin/sh
set -eu
cd "$(dirname "$0")/../.."

builder_image() {
  base=$(docker buildx imagetools inspect rust:1-bookworm --format '{{.Manifest.Digest}}' 2>/dev/null || true)
  if [ -z "$base" ]; then return 0; fi
  tag=$({ cat Cargo.toml Cargo.lock Dockerfile.test Dockerfile.gate-builder .forgejo/workflows/gate-builder.yml; printf '%s' "$base"; } | sha256sum | cut -c1-8)
  ref="harbor.vn.linuxguru.net/library/ellmephant-gate-builder:gate-$tag"
  if docker buildx imagetools inspect "$ref" >/dev/null 2>&1; then printf '%s' "$ref"; fi
}

create_job() {
  kubectl create -f - -o jsonpath='{.metadata.name}' <<YAML
apiVersion: batch/v1
kind: Job
metadata:
  generateName: gate-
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
          image: harbor.vn.linuxguru.net/library/ci-base:0.4.0
          command: ["/harness/build.sh"]
          securityContext:
            privileged: true
          env:
            - { name: REPO_URL,   value: "https://git.vn.linuxguru.net/${REPO}.git" }
            - { name: GIT_REF,    value: "${SHA}" }
            - { name: DOCKERFILE, value: "Dockerfile.test" }
            - { name: IMAGE,      value: "localhost/gate:${SHA}" }
            - { name: BUILDER,    value: "${builder}" }
            - { name: PUSH,       value: "0" }
          resources:
            requests: { cpu: "2", memory: 2Gi }
            limits:   { cpu: "4", memory: 8Gi }
YAML
}

job_state() {
  if [ "$(kubectl -n ci-builds get "job/$1" -o jsonpath='{.status.succeeded}' 2>/dev/null)" -ge 1 ] 2>/dev/null; then echo complete; return; fi
  if [ "$(kubectl -n ci-builds get "job/$1" -o jsonpath='{.status.failed}' 2>/dev/null)" -ge 1 ] 2>/dev/null; then echo failed; return; fi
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
echo "gate dependencies: ${builder:-none}"
builder=${builder:-rust:1-bookworm}

job=$(create_job)
echo "build job: $job"
state=$(wait_for_job "$job")
relay "$state" "$job"
[ "$state" = complete ]
