#!/usr/bin/env bash
#
# Build every Kustomization and validate the rendered manifests with
# kubeconform.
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

require_tools() {
  if ! command -v kustomize >/dev/null 2>&1; then
    printf '::error title=kustomize::kustomize is not installed. Install it with mise or from https://github.com/kubernetes-sigs/kustomize/releases.\n'
    return 1
  fi
  if ! command -v kubeconform >/dev/null 2>&1; then
    printf '::error title=kubeconform::kubeconform is not installed. Download it from https://github.com/yannh/kubeconform/releases.\n'
    return 1
  fi
}

run_kubeconform() {
  local directory="$1"

  kubeconform -strict -ignore-missing-schemas -summary "${directory}"
}

main() {
  local -a directories=()
  local -a build_failures=()
  local directory output
  local kubeconform_failed=false

  require_tools || return 1

  TEMP_DIR="$(mktemp -d)"
  trap cleanup EXIT

  mapfile -t directories < <(collect_kustomizations)

  if ((${#directories[@]} == 0)); then
    printf 'No Kustomizations found.\n'
    return 0
  fi

  for directory in "${directories[@]}"; do
    output="${TEMP_DIR}/$(printf '%s' "${directory}" | tr '/' '_').yaml"

    printf '::group::kustomize build %s\n' "${directory}"
    if ! build_kustomization "${directory}" "${output}"; then
      printf '::error title=Kustomize build failed::%s\n' "${directory}"
      build_failures+=("${directory}")
      rm -f "${output}"
    fi
    printf '::endgroup::\n'
  done

  if compgen -G "${TEMP_DIR}/*.yaml" >/dev/null; then
    printf '::group::kubeconform\n'
    if ! run_kubeconform "${TEMP_DIR}"; then
      kubeconform_failed=true
    fi
    printf '::endgroup::\n'
  fi

  if ((${#build_failures[@]} > 0)); then
    printf 'Kustomize build failed for:\n' >&2
    printf '  - %s\n' "${build_failures[@]}" >&2
  fi
  if [[ "${kubeconform_failed}" == true ]]; then
    printf 'kubeconform validation failed for successful renders in %s.\n' "${TEMP_DIR}" >&2
  fi
  if ((${#build_failures[@]} > 0)) || [[ "${kubeconform_failed}" == true ]]; then
    return 1
  fi
}

main "$@"
