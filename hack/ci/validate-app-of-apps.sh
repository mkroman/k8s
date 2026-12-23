#!/usr/bin/env bash
#
# Ensure the root app-of-apps Application keeps the sync options that stop
# Argo CD's controller-owned delete-hook finalizers from appearing as drift.
#
# Argo CD adds pre/post-delete finalizers to child Applications whose charts
# render delete hooks. With client-side apply the parent removes those
# finalizers on every sync; the controller then adds them back, leaving the
# child Applications permanently OutOfSync. Server-side apply treats
# metadata.finalizers as a set, and server-side diff ignores fields owned by
# the application controller, so the finalizers stay out of the diff.
#
# Usage:
#   ./hack/ci/validate-app-of-apps.sh [RENDERED_MANIFEST]
#
# Without an argument, the production overlay is rendered with `kustomize
# build`. validate-kustomize.sh passes its already-rendered overlay to avoid
# rendering it twice.
set -euo pipefail

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
readonly SCRIPT_DIR
REPO_ROOT="$(git -C "${SCRIPT_DIR}" rev-parse --show-toplevel)"
readonly REPO_ROOT
readonly OVERLAY="argo-cd/overlays/production"
readonly APP_NAME="apps"
readonly REQUIRED_OPTIONS=(
  "ServerSideApply=true"
  "ServerSideDiff=true"
)

TEMP_DIR=""

cleanup() {
  if [[ -n "${TEMP_DIR}" && -d "${TEMP_DIR}" ]]; then
    rm -rf "${TEMP_DIR}"
  fi
}

fail() {
  printf '::error title=App-of-apps sync policy::%s\n' "$*" >&2
  exit 1
}

if (($# > 1)); then
  fail "usage: ${0##*/} [RENDERED_MANIFEST]"
fi

command -v yq >/dev/null 2>&1 || fail "yq is not installed."

RENDERED=""
if (($# == 1)); then
  RENDERED="$1"
  [[ -r "${RENDERED}" ]] || fail "rendered manifest ${RENDERED} is not readable."
else
  command -v kustomize >/dev/null 2>&1 || fail "kustomize is not installed."
  TEMP_DIR="$(mktemp -d)"
  trap cleanup EXIT
  RENDERED="${TEMP_DIR}/rendered.yaml"
  if ! kustomize build "${REPO_ROOT}/${OVERLAY}" >"${RENDERED}"; then
    fail "kustomize build failed for ${OVERLAY}."
  fi
fi
readonly RENDERED

if ! yq -e "select(.kind == \"Application\" and .metadata.name == \"${APP_NAME}\")" \
  "${RENDERED}" >/dev/null; then
  fail "Application/${APP_NAME} is not rendered by ${OVERLAY}."
fi

mapfile -t options < <(
  yq -r "select(.kind == \"Application\" and .metadata.name == \"${APP_NAME}\") | .spec.syncPolicy.syncOptions[]?" \
    "${RENDERED}"
)

for required in "${REQUIRED_OPTIONS[@]}"; do
  found=false
  for option in "${options[@]}"; do
    if [[ "${option}" == "${required}" ]]; then
      found=true
      break
    fi
  done
  if [[ "${found}" != true ]]; then
    fail "Application/${APP_NAME} must set syncOptions '${required}' so controller-owned delete-hook finalizers do not drift."
  fi
done

printf 'Application/%s has required sync options: %s\n' \
  "${APP_NAME}" "${REQUIRED_OPTIONS[*]}"
