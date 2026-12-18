#!/usr/bin/env bash
#
# Decide whether a path-gated validation job needs to run.
#
# Usage:
#   ./hack/ci/detect-changes.sh SCOPE
#
# SCOPES:
#   yaml                     lint-yaml.sh inputs
#   kustomize                Kustomization inputs and app-of-apps inputs
#   helm                     Helm charts, shared Helm inputs, and chart lists
#   dashboards               Grafana dashboard and datasource inputs
#   vendored                 Vendored manifests and their locks
#   automation-actionlint    jactionlint inputs
#   automation-shellcheck    shellcheck inputs
#   automation-renovate      renovate-config-validator inputs
#   automation-zizmor        zizmor inputs
#
# The script writes GitHub Actions step outputs. Most scopes emit `run`;
# `helm` also emits `full` and the newline-delimited `charts` list.
#
# Change detection is fail-closed: manual runs, an unknown event, a missing
# history/base, or a failed diff all report that the checks must run. For pull
# requests the base is taken from the first parent of the checked-out merge
# commit (falling back to a merge-base with the base branch), never from the
# event payload's base SHA, which can be stale.
set -euo pipefail

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
readonly SCRIPT_DIR
REPO_ROOT="$(git -C "${SCRIPT_DIR}" rev-parse --show-toplevel)"
readonly REPO_ROOT

declare -a CHANGED_PATHS=()
UNCERTAIN=false
DIFF_BASE=""

usage() {
  printf 'usage: %s SCOPE\n' "${0##*/}" >&2
  printf 'Try one of: yaml, kustomize, helm, dashboards, vendored,\n' >&2
  printf 'automation-actionlint, automation-shellcheck, automation-renovate, automation-zizmor.\n' >&2
}

emit_output() {
  local name="$1"
  local value="$2"

  if [[ -n "${GITHUB_OUTPUT:-}" ]]; then
    printf '%s=%s\n' "${name}" "${value}" >>"${GITHUB_OUTPUT}"
  else
    printf '%s=%s\n' "${name}" "${value}"
  fi
}

emit_list_output() {
  local name="$1"
  shift

  if [[ -n "${GITHUB_OUTPUT:-}" ]]; then
    {
      printf '%s<<__DETECT_CHANGES_EOF__\n' "${name}"
      if (($# > 0)); then
        printf '%s\n' "$@"
      fi
      printf '__DETECT_CHANGES_EOF__\n'
    } >>"${GITHUB_OUTPUT}"
  else
    printf '%s:\n' "${name}"
    if (($# > 0)); then
      printf '%s\n' "$@"
    fi
  fi
}

warn_uncertain() {
  printf '::warning title=Change detection::%s; running the checks.\n' "$*"
  UNCERTAIN=true
}

detect_changed_paths() {
  local event="${EVENT_NAME:-}"
  local base=""
  local diff_output=""

  case "${event}" in
    workflow_dispatch)
      printf 'Manual run; running the checks.\n'
      UNCERTAIN=true
      return 0
      ;;
    pull_request)
      if git -C "${REPO_ROOT}" rev-parse --verify -q HEAD^2 >/dev/null 2>&1; then
        if ! base="$(git -C "${REPO_ROOT}" rev-parse --verify -q HEAD^1 2>/dev/null)"; then
          warn_uncertain "cannot resolve the pull request merge base commit"
          return 0
        fi
      elif [[ -n "${PR_BASE_REF:-}" ]] &&
        git -C "${REPO_ROOT}" rev-parse --verify -q "origin/${PR_BASE_REF}^{commit}" >/dev/null 2>&1; then
        if ! base="$(git -C "${REPO_ROOT}" merge-base HEAD "origin/${PR_BASE_REF}" 2>/dev/null)"; then
          warn_uncertain "cannot compute a merge-base with origin/${PR_BASE_REF}"
          return 0
        fi
      else
        warn_uncertain "cannot determine the pull request base"
        return 0
      fi
      ;;
    push)
      if [[ -n "${PUSH_BEFORE:-}" && ! "${PUSH_BEFORE}" =~ ^0+$ ]] &&
        git -C "${REPO_ROOT}" cat-file -e "${PUSH_BEFORE}^{commit}" 2>/dev/null; then
        base="${PUSH_BEFORE}"
      else
        warn_uncertain "cannot determine the previous push commit"
        return 0
      fi
      ;;
    *)
      warn_uncertain "unknown event '${event}'"
      return 0
      ;;
  esac

  if ! diff_output="$(git -C "${REPO_ROOT}" diff --name-only --no-renames "${base}" HEAD)"; then
    warn_uncertain "cannot diff ${base}..HEAD"
    return 0
  fi

  DIFF_BASE="${base}"
  if [[ -n "${diff_output}" ]]; then
    mapfile -t CHANGED_PATHS <<<"${diff_output}"
  fi
}

path_matches() {
  local path="$1"
  shift
  local pattern

  for pattern in "$@"; do
    if [[ "${path}" =~ ${pattern} ]]; then
      return 0
    fi
  done
  return 1
}

any_changed_matches() {
  local path

  for path in "${CHANGED_PATHS[@]}"; do
    if path_matches "${path}" "$@"; then
      return 0
    fi
  done
  return 1
}

path_is_within_dir() {
  local path="$1"
  local directory="$2"

  [[ "${path}" == "${directory}" || "${path}" == "${directory}/"* ]]
}

declare -A KUSTOMIZE_DIRS=()

collect_kustomize_dirs() {
  local files=""
  local file

  if ! files="$(git -C "${REPO_ROOT}" ls-files '*kustomization.yaml' '*kustomization.yml')"; then
    warn_uncertain "cannot list kustomization files"
    return 0
  fi

  while IFS= read -r file; do
    [[ -n "${file}" ]] || continue
    KUSTOMIZE_DIRS["$(dirname -- "${file}")"]=1
  done <<<"${files}"
}

has_kustomize_ancestor() {
  local path="$1"
  local directory

  directory="$(dirname -- "${path}")"
  while true; do
    if [[ -n "${KUSTOMIZE_DIRS[${directory}]:-}" ]]; then
      return 0
    fi
    if [[ "${directory}" == "." || "${directory}" == "/" ]]; then
      break
    fi
    directory="$(dirname -- "${directory}")"
  done
  return 1
}

detect_yaml() {
  local run=false
  local path

  if [[ "${UNCERTAIN}" == true ]]; then
    run=true
  else
    for path in "${CHANGED_PATHS[@]}"; do
      if path_matches "${path}" \
        '^hack/ci/(lint-yaml\.sh|yamllint\.yaml|detect-changes\.sh)$' \
        '^\.github/workflows/validate-manifests\.yaml$'; then
        run=true
        break
      fi
      if path_matches "${path}" '\.(yaml|yml)$' &&
        ! path_matches "${path}" '(^|/)(templates|charts)/' &&
        ! path_matches "${path}" '^\.github/workflows/'; then
        run=true
        break
      fi
    done
  fi

  emit_output run "${run}"
  if [[ "${run}" == true ]]; then
    printf 'YAML lint inputs changed; running yamllint.\n'
  else
    printf 'No YAML lint inputs changed; skipping yamllint.\n'
  fi
}

detect_kustomize() {
  local run=false
  local path

  if [[ "${UNCERTAIN}" == true ]]; then
    run=true
  else
    collect_kustomize_dirs
    if [[ "${UNCERTAIN}" == true ]]; then
      run=true
    else
      for path in "${CHANGED_PATHS[@]}"; do
        if path_matches "${path}" \
          '^hack/ci/(validate-kustomize|validate-app-of-apps|detect-changes)\.sh$' \
          '^mise\.(toml|lock)$' \
          '^\.github/workflows/validate-manifests\.yaml$' \
          '(^|/)kustomization\.ya?ml$' ||
          has_kustomize_ancestor "${path}"; then
          run=true
          break
        fi
      done
    fi
  fi

  emit_output run "${run}"
  if [[ "${run}" == true ]]; then
    printf 'Kustomize inputs changed; running builds and validation.\n'
  else
    printf 'No Kustomize inputs changed; skipping builds and validation.\n'
  fi
}

declare -A CHART_DIRS=()
declare -A BASE_CHART_DIRS=()

collect_chart_dirs() {
  local files=""
  local file

  if ! files="$(git -C "${REPO_ROOT}" ls-files '*Chart.yaml')"; then
    warn_uncertain "cannot list Helm charts"
    return 0
  fi

  while IFS= read -r file; do
    [[ -n "${file}" ]] || continue
    CHART_DIRS["$(dirname -- "${file}")"]=1
  done <<<"${files}"

  if [[ -n "${DIFF_BASE}" ]]; then
    if ! files="$(git -C "${REPO_ROOT}" ls-tree -r --name-only "${DIFF_BASE}")"; then
      warn_uncertain "cannot list charts at ${DIFF_BASE}"
      return 0
    fi
    while IFS= read -r file; do
      [[ "${file}" == *Chart.yaml ]] || continue
      BASE_CHART_DIRS["$(dirname -- "${file}")"]=1
    done <<<"${files}"
  fi
}

path_in_dirs() {
  local path="$1"
  shift
  local directory

  for directory in "$@"; do
    if path_is_within_dir "${path}" "${directory}"; then
      return 0
    fi
  done
  return 1
}

detect_helm() {
  local full=false
  local run=false
  local path
  local directory
  local -A changed_charts=()
  local -a chart_list=()

  if [[ "${UNCERTAIN}" == true ]]; then
    full=true
  else
    collect_chart_dirs
    if [[ "${UNCERTAIN}" == true ]]; then
      full=true
    else
      for path in "${CHANGED_PATHS[@]}"; do
        if path_matches "${path}" \
          '^apps/values\.yaml$' \
          '^apps/templates/' \
          '^hack/e2e/' \
          '^hack/ci/validate-[^/]*\.sh$' \
          '^hack/ci/chart-cases/' \
          '^hack/ci/detect-changes\.sh$' \
          '^mise\.(toml|lock)$' \
          '^\.github/workflows/validate-manifests\.yaml$'; then
          full=true
          break
        fi

        if path_in_dirs "${path}" "${!CHART_DIRS[@]}"; then
          for directory in "${!CHART_DIRS[@]}"; do
            if path_is_within_dir "${path}" "${directory}"; then
              changed_charts["${directory}"]=1
            fi
          done
          continue
        fi

        if path_in_dirs "${path}" "${!BASE_CHART_DIRS[@]}"; then
          # A chart that existed in the base commit was removed or moved out of
          # its old directory; validate everything rather than guessing.
          full=true
          break
        fi
      done
    fi
  fi

  if [[ "${full}" == true ]]; then
    run=true
  elif ((${#changed_charts[@]} > 0)); then
    mapfile -t chart_list < <(printf '%s\n' "${!changed_charts[@]}" | sort)
    run=true
  fi

  emit_output run "${run}"
  emit_output full "${full}"
  emit_list_output charts "${chart_list[@]}"

  if [[ "${run}" != true ]]; then
    printf 'No Helm inputs changed; skipping chart validation.\n'
  elif [[ "${full}" == true ]]; then
    printf 'Shared Helm inputs changed; running full chart validation.\n'
  else
    printf 'Changed Helm charts: %s\n' "${chart_list[*]}"
  fi
}

detect_dashboards() {
  local run=false

  if [[ "${UNCERTAIN}" == true ]]; then
    run=true
  elif any_changed_matches \
    '^grafana/dashboards/' \
    '^grafana/templates/configmap\.datasources\.yaml$' \
    '^hack/ci/validate-dashboards\.py$' \
    '^hack/ci/detect-changes\.sh$' \
    '^\.github/workflows/validate-manifests\.yaml$'; then
    run=true
  fi

  emit_output run "${run}"
  if [[ "${run}" == true ]]; then
    printf 'Dashboard inputs changed; validating dashboards.\n'
  else
    printf 'No dashboard inputs changed; skipping dashboard validation.\n'
  fi
}

detect_vendored() {
  local run=false

  if [[ "${UNCERTAIN}" == true ]]; then
    run=true
  elif any_changed_matches \
    '^revendor/catalog\.toml$' \
    '^revendor/locks/' \
    '^argo-cd/' \
    '^prometheus-operator/' \
    '^gateway-api/' \
    '^cloudnative-pg/' \
    '^sealed-secrets/' \
    '^\.github/actions/setup-release-binary/' \
    '^hack/ci/detect-changes\.sh$' \
    '^\.github/workflows/validate-manifests\.yaml$'; then
    run=true
  fi

  emit_output run "${run}"
  if [[ "${run}" == true ]]; then
    printf 'Vendored manifest inputs changed; checking vendored manifests.\n'
  else
    printf 'No vendored manifest inputs changed; skipping vendored check.\n'
  fi
}

detect_actionlint() {
  local run=false

  if [[ "${UNCERTAIN}" == true ]]; then
    run=true
  elif any_changed_matches \
    '^\.github/' \
    '^mise\.(toml|lock)$' \
    '^hack/ci/detect-changes\.sh$'; then
    run=true
  fi

  emit_output run "${run}"
  if [[ "${run}" == true ]]; then
    printf 'Workflow lint inputs changed; running jactionlint.\n'
  else
    printf 'No workflow lint inputs changed; skipping jactionlint.\n'
  fi
}

detect_shellcheck() {
  local run=false

  if [[ "${UNCERTAIN}" == true ]]; then
    run=true
  elif any_changed_matches \
    '^hack/ci/[^/]*\.sh$' \
    '^mise\.(toml|lock)$'; then
    run=true
  fi

  emit_output run "${run}"
  if [[ "${run}" == true ]]; then
    printf 'Shell script inputs changed; running shellcheck.\n'
  else
    printf 'No shell script inputs changed; skipping shellcheck.\n'
  fi
}

detect_renovate() {
  local run=false

  if [[ "${UNCERTAIN}" == true ]]; then
    run=true
  elif any_changed_matches \
    '^renovate\.json$' \
    '^\.github/workflows/validate-automation\.yaml$' \
    '^hack/ci/detect-changes\.sh$'; then
    run=true
  fi

  emit_output run "${run}"
  if [[ "${run}" == true ]]; then
    printf 'Renovate configuration inputs changed; validating renovate.json.\n'
  else
    printf 'No Renovate configuration inputs changed; skipping validation.\n'
  fi
}

detect_zizmor() {
  local run=false

  if [[ "${UNCERTAIN}" == true ]]; then
    run=true
  elif any_changed_matches \
    '^\.github/' \
    '^mise\.(toml|lock)$' \
    '^hack/ci/detect-changes\.sh$'; then
    run=true
  fi

  emit_output run "${run}"
  if [[ "${run}" == true ]]; then
    printf 'Workflow security inputs changed; running zizmor.\n'
  else
    printf 'No workflow security inputs changed; skipping zizmor.\n'
  fi
}

main() {
  local scope="${1:-}"

  if [[ -z "${scope}" || "$#" -gt 1 ]]; then
    usage
    return 2
  fi

  case "${scope}" in
    yaml | kustomize | helm | dashboards | vendored | automation-actionlint | automation-shellcheck | automation-renovate | automation-zizmor)
      ;;
    *)
      usage
      return 2
      ;;
  esac

  detect_changed_paths

  case "${scope}" in
    yaml)
      detect_yaml
      ;;
    kustomize)
      detect_kustomize
      ;;
    helm)
      detect_helm
      ;;
    dashboards)
      detect_dashboards
      ;;
    vendored)
      detect_vendored
      ;;
    automation-actionlint)
      detect_actionlint
      ;;
    automation-shellcheck)
      detect_shellcheck
      ;;
    automation-renovate)
      detect_renovate
      ;;
    automation-zizmor)
      detect_zizmor
      ;;
  esac
}

main "$@"
