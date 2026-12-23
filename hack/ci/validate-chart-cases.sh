#!/usr/bin/env bash
#
# Render and validate chart case files under hack/ci/chart-cases/.
#
# Usage:
#   ./hack/ci/validate-chart-cases.sh [CHART ...]
#
# With chart arguments, only case files whose `chart` matches one of the
# repository-relative chart directories are validated. With no arguments, all
# case files are validated.
#
# A case file is declarative:
#
#   chart: stalwart
#   commonValues: true
#   render:
#     - values-kind.yaml
#     - values-prod.yaml
#   mustFail:
#     - name: rocksdb-without-persistence
#       args: ["--set", "persistence.enabled=false"]
#       match: "persistence.enabled must be true"
#
# This keeps data-safety and rollout guards in tests without adding a
# service-specific shell script for every chart.
set -euo pipefail

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
readonly SCRIPT_DIR
REPO_ROOT="$(git -C "${SCRIPT_DIR}" rev-parse --show-toplevel)"
readonly REPO_ROOT
readonly CASE_DIR="${SCRIPT_DIR}/chart-cases"
readonly COMMON_VALUES="${REPO_ROOT}/hack/e2e/values-common.yaml"

TEMP_DIR="$(mktemp -d)"
readonly TEMP_DIR
FAILURES=()
REPO_COUNT=0

cleanup() {
  rm -rf "${TEMP_DIR}"
}
trap cleanup EXIT

die() {
  printf '::error title=chart cases::%s\n' "$*" >&2
  exit 1
}

require_tool() {
  command -v "$1" >/dev/null 2>&1 || die "$1 is required"
}

# Copy the chart into TEMP_DIR and build its dependencies there, mirroring
# validate-helm.sh: building must never modify the checkout, and charts with
# dependencies cannot be linted or rendered reliably from the source tree.
prepare_chart() {
  local chart="$1"
  local copy="${TEMP_DIR}/charts/${chart}"
  local repo

  rm -rf "${copy}"
  mkdir -p "$(dirname "${copy}")"
  cp -a "${REPO_ROOT}/${chart}" "${copy}"

  while IFS= read -r repo; do
    [[ -n "${repo}" ]] || continue
    if ! helm repo add "case-${REPO_COUNT}" "${repo}" --force-update >/dev/null 2>&1; then
      printf '::error title=Helm repository::Unable to add %s\n' "${repo}" >&2
      return 1
    fi
    REPO_COUNT=$((REPO_COUNT + 1))
  done < <(
    helm dependency list "${copy}" 2>/dev/null |
      awk 'NR > 1 && $3 ~ /^https?:\/\// { print $3 }' |
      sort -u
  )

  if helm dependency list "${copy}" 2>/dev/null |
    awk 'NR > 1 { found = 1 } END { exit !found }'; then
    helm repo update >/dev/null 2>&1 || true
    if ! helm dependency build "${copy}" >/dev/null; then
      printf '::error title=Helm dependency build failed::%s\n' "${chart}" >&2
      return 1
    fi
  fi

  printf '%s\n' "${copy}"
}

render_case() {
  local chart="$1"
  local chart_dir="$2"
  local name="$3"
  local common="$4"
  local values_file="$5"
  local output="${TEMP_DIR}/${chart}-${name}.yaml"
  local -a args=()

  if [[ "${common}" == "true" ]]; then
    args+=(-f "${COMMON_VALUES}")
  fi
  if [[ -n "${values_file}" ]]; then
    [[ -f "${chart_dir}/${values_file}" ]] ||
      die "${chart}: missing ${values_file}"
    args+=(-f "${chart_dir}/${values_file}")
  fi

  if ! helm template "${chart}" "${chart_dir}" --namespace "${chart}" \
    "${args[@]}" >"${output}"; then
    FAILURES+=("${chart}: render ${name} failed")
    return
  fi

  if ! kubeconform -strict -ignore-missing-schemas -summary "${output}" >/dev/null; then
    FAILURES+=("${chart}: kubeconform failed for ${name}")
  else
    printf 'Rendered and validated %s (%s)\n' "${chart}" "${name}"
  fi
}

expect_failure() {
  local chart="$1"
  local chart_dir="$2"
  local name="$3"
  local match="$4"
  shift 4
  local output status

  set +e
  output="$(helm template "${chart}" "${chart_dir}" \
    --namespace "${chart}" "$@" 2>&1)"
  status=$?
  set -e

  if ((status == 0)); then
    FAILURES+=("${chart}: ${name} unexpectedly rendered")
    return
  fi
  if [[ -n "${match}" ]] && ! grep -Fq "${match}" <<<"${output}"; then
    FAILURES+=("${chart}: ${name} failed without the expected message: ${match}")
    printf '%s\n' "${output}" >&2
    return
  fi
  printf 'Verified expected failure %s (%s)\n' "${chart}" "${name}"
}

normalize_chart_filter() {
  local chart="$1"

  chart="${chart#./}"
  chart="${chart%/}"
  if [[ -z "${chart}" || "${chart}" == /* || "/${chart}/" == *"/../"* ]]; then
    die "invalid chart argument: ${1}"
  fi
  printf '%s\n' "${chart}"
}

main() {
  local case_file chart chart_dir common name values_file match chart_arg
  local -a args=()
  local -A selected_charts=()
  local count=0

  for chart_arg in "$@"; do
    chart_arg="$(normalize_chart_filter "${chart_arg}")" ||
      return 1
    selected_charts["${chart_arg}"]=1
  done

  require_tool helm
  require_tool kubeconform
  require_tool yq
  require_tool jq

  [[ -d "${CASE_DIR}" ]] || {
    printf 'No chart case files.\n'
    return 0
  }

  while IFS= read -r case_file; do
    [[ -n "${case_file}" ]] || continue
    chart="$(yq -r '.chart' "${case_file}")"
    [[ -n "${chart}" && "${chart}" != "null" ]] ||
      die "${case_file#"${REPO_ROOT}/"}: chart is required"
    if ((${#selected_charts[@]} > 0)) &&
      [[ -z "${selected_charts[${chart}]:-}" ]]; then
      continue
    fi
    [[ -d "${REPO_ROOT}/${chart}" ]] ||
      die "${case_file#"${REPO_ROOT}/"}: chart ${chart} does not exist"

    chart_dir="$(prepare_chart "${chart}")" ||
      die "${chart}: dependency preparation failed"

    helm lint --strict "${chart_dir}" >/dev/null ||
      die "${chart}: helm lint --strict failed"

    common="$(yq -r '.commonValues // false' "${case_file}")"

    while IFS= read -r values_file; do
      [[ -n "${values_file}" ]] || continue
      render_case "${chart}" "${chart_dir}" "${values_file}" "${common}" "${values_file}"
      count=$((count + 1))
    done < <(yq -r '.render[]?' "${case_file}")

    while IFS= read -r name; do
      [[ -n "${name}" ]] || continue
      mapfile -t args < <(yq -r ".mustFail[] | select(.name == \"${name}\") | .args[]?" "${case_file}")
      match="$(yq -r ".mustFail[] | select(.name == \"${name}\") | .match // \"\"" "${case_file}")"
      expect_failure "${chart}" "${chart_dir}" "${name}" "${match}" "${args[@]}"
      count=$((count + 1))
    done < <(yq -r '.mustFail[].name?' "${case_file}")
  done < <(find "${CASE_DIR}" -maxdepth 1 -type f -name '*.yaml' | sort)

  if ((${#FAILURES[@]} > 0)); then
    printf '\n' >&2
    printf '%s\n' "${FAILURES[@]}" >&2
    die "${#FAILURES[@]} chart case failure(s)"
  fi

  if ((count == 0 && ${#selected_charts[@]} > 0)); then
    printf 'No chart cases matched: %s\n' "$*"
    return 0
  fi

  printf 'Validated %d chart case(s).\n' "${count}"
}

main "$@"
