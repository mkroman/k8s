#!/usr/bin/env bash
#
# Build every Kustomization, validate the rendered manifests with kubeconform,
# and check the app-of-apps sync policy on the already-rendered overlay.
#
# Unknown CRD schemas are skipped because the repository does not publish
# schemas for every operator; known Kubernetes kinds are still checked
# strictly. All builds are attempted so one broken overlay does not hide
# failures in the others.
set -euo pipefail

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
readonly SCRIPT_DIR
REPO_ROOT="$(git -C "${SCRIPT_DIR}" rev-parse --show-toplevel)"
readonly REPO_ROOT
readonly APP_OF_APPS_OVERLAY="argo-cd/overlays/production"
TEMP_DIR=""

cleanup() {
  if [[ -n "${TEMP_DIR}" && -d "${TEMP_DIR}" ]]; then
    rm -rf "${TEMP_DIR}"
  fi
}

collect_kustomizations() {
  local file
  while IFS= read -r file; do
    dirname "${file}"
  done < <(git -C "${REPO_ROOT}" ls-files '*kustomization.yaml' '*kustomization.yml') |
    sort -u
}

build_kustomization() {
  local directory="$1"
  local output="$2"

  kustomize build "${REPO_ROOT}/${directory}" >"${output}"
}

run_kubeconform() {
  local directory="$1"

  if ! command -v kubeconform >/dev/null 2>&1; then
    printf '::error title=kubeconform::kubeconform is not installed. Download it from https://github.com/yannh/kubeconform/releases.\n'
    return 1
  fi

  kubeconform -strict -ignore-missing-schemas -summary "${directory}"
}

main() {
  local -a directories=()
  local -a failures=()
  local directory output
  local overlay_built=false
  local overlay_output=""

  if ! command -v kustomize >/dev/null 2>&1; then
    printf '::error title=kustomize::kustomize is not installed. Install it with mise or from https://github.com/kubernetes-sigs/kustomize/releases.\n'
    return 1
  fi

  TEMP_DIR="$(mktemp -d)"
  trap cleanup EXIT

  mapfile -t directories < <(collect_kustomizations)

  if ((${#directories[@]} == 0)); then
    printf 'No Kustomizations found.\n'
    printf '::error title=App-of-apps sync policy::%s is not a kustomization directory.\n' \
      "${APP_OF_APPS_OVERLAY}"
    return 1
  fi

  for directory in "${directories[@]}"; do
    output="${TEMP_DIR}/$(printf '%s' "${directory}" | tr '/' '_').yaml"

    printf '::group::kustomize build %s\n' "${directory}"
    if ! build_kustomization "${directory}" "${output}"; then
      printf '::error title=Kustomize build failed::%s\n' "${directory}"
      failures+=("${directory}")
    elif [[ "${directory}" == "${APP_OF_APPS_OVERLAY}" ]]; then
      overlay_built=true
      overlay_output="${output}"
    fi
    printf '::endgroup::\n'
  done

  if ((${#failures[@]} > 0)); then
    printf 'Kustomize build failed for:\n' >&2
    printf '  - %s\n' "${failures[@]}" >&2
    return 1
  fi

  printf '::group::kubeconform\n'
  run_kubeconform "${TEMP_DIR}"
  printf '::endgroup::\n'

  if [[ "${overlay_built}" != true ]]; then
    printf '::error title=App-of-apps sync policy::%s is not a kustomization directory.\n' \
      "${APP_OF_APPS_OVERLAY}"
    return 1
  fi

  printf '::group::app-of-apps sync policy\n'
  if ! "${SCRIPT_DIR}/validate-app-of-apps.sh" "${overlay_output}"; then
    printf '::error title=validate-kustomize::app-of-apps sync policy check failed.\n'
    printf '::endgroup::\n'
    return 1
  fi
  printf '::endgroup::\n'
}

main "$@"
