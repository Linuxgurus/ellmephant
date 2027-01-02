#!/bin/sh
set -eu
cd "$(dirname "$0")/../.."

registry=harbor.vn.linuxguru.net

builder_image() {
  base=$(docker buildx imagetools inspect harbor.vn.linuxguru.net/dockerhub/library/rust:1-bookworm --format '{{.Manifest.Digest}}' 2>/dev/null || true)
  if [ -z "$base" ]; then return 0; fi
  tag=$({ cat Cargo.toml Cargo.lock Dockerfile.gate-builder Dockerfile.gate .forgejo/workflows/gate-builder.yml; printf '%s' "$base"; } | sha256sum | cut -c1-8)
  ref="$registry/library/ellmephant-gate-builder:gate-$tag"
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
        - name: gate
          image: "$registry/library/ci-base:0.4.1"
          command: ["/bin/sh", "-c", 'eval "\$GATE_SCRIPT"']
          securityContext:
            privileged: true
          env:
            - { name: REPO_URL, value: "https://git.vn.linuxguru.net/${REPO}.git" }
            - { name: GIT_REF,  value: "${SHA}" }
            - { name: BUILDER,  value: "${builder}" }
            - name: GATE_SCRIPT
              value: |
                set -eu
                git clone --quiet "\$REPO_URL" /tmp/repo
                git -C /tmp/repo fetch --quiet --depth 1 origin "\$GIT_REF"
                git -C /tmp/repo checkout --quiet FETCH_HEAD
                cd /tmp/repo
                echo "== build gate image"
                buildah build --layers=false --build-arg "BUILDER=\$BUILDER" -f Dockerfile.gate -t "localhost/gate:\$GIT_REF" .
                ctr=\$(buildah from "localhost/gate:\$GIT_REF")
                trap 'buildah rm "\$ctr" >/dev/null 2>&1 || true' EXIT
                echo "== lint"
                buildah run "\$ctr" -- sh -c 'cd /src && cargo fmt --all --check && cargo clippy --all-targets --all-features -- -D warnings'
                echo "== test"
                buildah run "\$ctr" -- sh -c 'cd /src && cargo test --locked && cargo test --locked --no-default-features'
                echo "== gate passed"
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
echo "gate base image: ${builder:-Harbor toolchain image (no dependency image)}"
builder=${builder:-harbor.vn.linuxguru.net/dockerhub/library/rust:1-bookworm}

job=$(create_job)
echo "build job: $job"
state=$(wait_for_job "$job")
relay "$state" "$job"
[ "$state" = complete ]
