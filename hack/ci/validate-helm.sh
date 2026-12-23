#!/usr/bin/env bash
#
# Render Helm charts and validate the manifests with kubeconform.
#
# Usage:
#   ./hack/ci/validate-helm.sh [CHART ...]
#
# With chart arguments, only those repository-relative chart directories are
# validated. Arguments may use a leading "./" or a trailing "/". Absolute
# paths and paths that escape the repository are rejected. With no arguments,
# every chart is validated.
#
# Charts are copied to a temporary directory so dependency builds never
# modify the checkout. All charts are attempted so one broken chart does not
# hide failures in the others. Repository URLs are read from each chart's
# dependency list; repositories are deduplicated before `helm repo update`.
# Dependency builds are retried a bounded number of times so transient chart
# download failures (for example, GitHub release CDN 503s) recover.
#
# Every Helm values file referenced by apps/values.yaml is rendered with the
# chart defaults: source.helm.valueFiles for applications and element
# valueFile for applicationSets, resolved relative to each source.path. A
# referenced file that is missing from the chart is a hard error.
set -euo pipefail

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
readonly SCRIPT_DIR
REPO_ROOT="$(git -C "${SCRIPT_DIR}" rev-parse --show-toplevel)"
readonly REPO_ROOT
readonly APPS_VALUES="${REPO_ROOT}/apps/values.yaml"
readonly RENDER_NAMESPACE="monitoring"
readonly DEPENDENCY_BUILD_ATTEMPTS=5
readonly DEPENDENCY_BUILD_INITIAL_DELAY=2

TEMP_DIR=""
declare -A SEEN_REPOS=()
declare -A OVERLAY_VALUES=()
REPO_COUNT=0
FAILURES=()

cleanup() {
  if [[ -n "${TEMP_DIR}" && -d "${TEMP_DIR}" ]]; then
    rm -rf "${TEMP_DIR}"
  fi
}

collect_charts() {
  local file
  while IFS= read -r file; do
    dirname "${file}"
  done < <(git -C "${REPO_ROOT}" ls-files '*Chart.yaml') |
    sort -u
}

collect_values_overlays() {
  local chart values_file row rows

  if [[ ! -f "${APPS_VALUES}" ]]; then
    printf '::error title=Helm validation::%s is missing; cannot validate referenced values files.\n' \
      "${APPS_VALUES}" >&2
    return 1
  fi

  # Collect values files from single-instance applications and from
  # applicationSets, treating missing or null catalog lists as empty. Missing
  # source.path or valueFile values become empty fields so the incomplete
  # reference check below rejects them. The final sort -u orders and
  # deduplicates the (chart, values file) pairs.
  # shellcheck disable=SC2016 # $chart and $file are yq variables, not shell variables.
  if ! rows="$(
    yq -r '
      (
        (.applications // [])[]
        | select(.source.helm.valueFiles != null)
        | (.source.path // "") as $chart
        | .source.helm.valueFiles[]
        | ((. // "") as $file | $chart + "\t" + $file)
      ),
      (
        (.applicationSets // [])[]
        | (.source.path // "") as $chart
        | (.elements // [])[]
        | ((.valueFile // "") as $file | $chart + "\t" + $file)
      )
    ' "${APPS_VALUES}" | sort -u
  )"; then
    printf '::error title=Helm validation::cannot read values-file references from %s.\n' \
      "${APPS_VALUES}" >&2
    return 1
  fi

  while IFS= read -r row; do
    if [[ -z "${row}" ]]; then
      continue
    fi
    IFS=$'\t' read -r chart values_file <<<"${row}"
    if [[ -z "${chart}" || -z "${values_file}" ]]; then
      printf '::error title=Helm validation::apps/values.yaml contains an incomplete values-file reference.\n' >&2
      return 1
    fi

    if [[ ! -f "${REPO_ROOT}/${chart}/Chart.yaml" ]]; then
      printf '::error title=Helm validation::apps/values.yaml references %s for %s, which is not a local chart directory.\n' \
        "${values_file}" "${chart}" >&2
      return 1
    fi
    if [[ ! -f "${REPO_ROOT}/${chart}/${values_file}" ]]; then
      printf '::error title=Helm validation::apps/values.yaml references missing values file %s/%s.\n' \
        "${chart}" "${values_file}" >&2
      return 1
    fi

    OVERLAY_VALUES["${chart}"]+="${values_file}"$'\n'
  done <<<"${rows}"
}

normalize_chart() {
  local chart="$1"
  local component index
  local -a components=()
  local -a normalized=()

  if [[ "${chart}" == /* ]]; then
    printf '::error title=Helm validation::%s is an absolute path; pass a repository-relative chart directory.\n' \
      "${chart}" >&2
    return 1
  fi

  local IFS='/'
  read -r -a components <<<"${chart}"
  for component in "${components[@]}"; do
    case "${component}" in
      '' | '.')
        ;;
      '..')
        if ((${#normalized[@]} == 0)); then
          printf '::error title=Helm validation::%s escapes the repository; chart arguments must stay below %s.\n' \
            "${chart}" "${REPO_ROOT}" >&2
          return 1
        fi
        index=$((${#normalized[@]} - 1))
        unset "normalized[${index}]"
        ;;
      *)
        normalized+=("${component}")
        ;;
    esac
  done

  if ((${#normalized[@]} == 0)); then
    printf '::error title=Helm validation::%s is not a chart directory.\n' \
      "${chart}" >&2
    return 1
  fi

  printf '%s\n' "${normalized[*]}"
}

chart_release_name() {
  local chart="$1"
  local name="${chart//\//-}"

  if [[ ! "${name}" =~ ^[a-z0-9]([-a-z0-9]*[a-z0-9])?(\.[a-z0-9]([-a-z0-9]*[a-z0-9])?)*$ ]]; then
    printf '::error title=Helm validation::%s does not map to a valid Helm release name: %s\n' \
      "${chart}" "${name}" >&2
    return 1
  fi

  printf '%s\n' "${name}"
}

add_chart_repositories() {
  local chart="$1"
  local repo

  while IFS= read -r repo; do
    [[ -n "${repo}" ]] || continue
    [[ -n "${SEEN_REPOS[${repo}]:-}" ]] && continue

    SEEN_REPOS["${repo}"]=1
    if ! helm repo add "ci-${REPO_COUNT}" "${repo}" --force-update >/dev/null 2>&1; then
      printf '::warning title=Helm repository::Unable to add %s\n' "${repo}" >&2
      FAILURES+=("repository: ${repo}")
    fi
    REPO_COUNT=$((REPO_COUNT + 1))
  done < <(
    helm dependency list "${REPO_ROOT}/${chart}" 2>/dev/null |
      awk 'NR > 1 && $3 ~ /^https?:\/\// { print $3 }' |
      sort -u
  )
}

build_dependencies() {
  local chart="$1"
  local copy="$2"
  local log="$3"
  local attempt
  local delay="${DEPENDENCY_BUILD_INITIAL_DELAY}"

  for ((attempt = 1; attempt <= DEPENDENCY_BUILD_ATTEMPTS; attempt++)); do
    # Re-copy the chart so a partial download cannot poison the next attempt.
    rm -rf "${copy}"
    cp -a "${REPO_ROOT}/${chart}" "${copy}"

    if helm dependency build "${copy}" >/dev/null 2>"${log}"; then
      return 0
    fi

    printf '::warning title=Helm dependency build::Attempt %d/%d failed for %s\n' \
      "${attempt}" "${DEPENDENCY_BUILD_ATTEMPTS}" "${chart}" >&2

    if ((attempt < DEPENDENCY_BUILD_ATTEMPTS)); then
      sleep "${delay}"
      delay=$((delay * 2))
    fi
  done

  return 1
}

render_chart() {
  local chart="$1"
  local name="$2"
  local copy="${TEMP_DIR}/charts/${name}"
  local output="${TEMP_DIR}/rendered/${name}.yaml"
  local log="${TEMP_DIR}/${name}-dependency-build.log"
  local overlay overlay_name overlay_output index=0

  if ! build_dependencies "${chart}" "${copy}" "${log}"; then
    cat "${log}" >&2
    printf '::error title=Helm dependency build failed::%s\n' "${chart}"
    return 1
  fi

  if ! helm lint "${copy}" --with-subcharts; then
    printf '::error title=Helm lint failed::%s\n' "${chart}"
    return 1
  fi

  if ! helm template "${name}" "${copy}" \
    --namespace "${RENDER_NAMESPACE}" \
    --include-crds >"${output}"; then
    printf '::error title=Helm template failed::%s\n' "${chart}"
    return 1
  fi

  while IFS= read -r overlay; do
    [[ -n "${overlay}" ]] || continue
    index=$((index + 1))
    overlay_name="${name}-values-${index}"
    overlay_output="${TEMP_DIR}/rendered/${overlay_name}.yaml"

    if ! helm template "${overlay_name}" "${copy}" \
      --namespace "${RENDER_NAMESPACE}" \
      --include-crds \
      -f "${copy}/${overlay}" >"${overlay_output}"; then
      printf '::error title=Helm template failed::%s with %s\n' "${chart}" "${overlay}"
      return 1
    fi
  done <<<"${OVERLAY_VALUES["${chart}"]:-}"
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
  local -a charts=()
  local -A seen_charts=()
  local -A chart_names=()
  local chart name normalized

  TEMP_DIR="$(mktemp -d)"
  trap cleanup EXIT
  mkdir -p \
    "${TEMP_DIR}/charts" \
    "${TEMP_DIR}/rendered" \
    "${TEMP_DIR}/helm/config" \
    "${TEMP_DIR}/helm/data" \
    "${TEMP_DIR}/helm/cache" \
    "${TEMP_DIR}/helm/repository"
  export HELM_CONFIG_HOME="${TEMP_DIR}/helm/config"
  export HELM_DATA_HOME="${TEMP_DIR}/helm/data"
  export HELM_CACHE_HOME="${TEMP_DIR}/helm/cache"
  export HELM_REPOSITORY_CONFIG="${TEMP_DIR}/helm/config/repositories.yaml"
  export HELM_REPOSITORY_CACHE="${TEMP_DIR}/helm/repository"

  if ! command -v yq >/dev/null 2>&1; then
    printf '::error title=Helm validation::yq is required to read values-file references from apps/values.yaml.\n' >&2
    return 1
  fi
  collect_values_overlays || return 1

  if (($# > 0)); then
    for chart in "$@"; do
      normalized="$(normalize_chart "${chart}")" || return 1
      if [[ -n "${seen_charts[${normalized}]:-}" ]]; then
        printf 'Skipping duplicate chart argument: %s\n' "${normalized}" >&2
        continue
      fi
      seen_charts["${normalized}"]=1

      if [[ ! -f "${REPO_ROOT}/${normalized}/Chart.yaml" ]]; then
        printf '::error title=Helm validation::%s is not a chart directory.\n' \
          "${normalized}" >&2
        return 1
      fi
      charts+=("${normalized}")
    done
  else
    mapfile -t charts < <(collect_charts)
  fi

  if ((${#charts[@]} == 0)); then
    printf 'No Helm charts found.\n'
    return 0
  fi

  for chart in "${charts[@]}"; do
    name="$(chart_release_name "${chart}")" || return 1
    if [[ -n "${chart_names[${name}]:-}" ]]; then
      printf '::error title=Helm validation::%s and %s both map to Helm release name %s; validate them separately.\n' \
        "${chart_names[${name}]}" "${chart}" "${name}" >&2
      return 1
    fi
    chart_names["${name}"]="${chart}"
  done

  for chart in "${charts[@]}"; do
    add_chart_repositories "${chart}"
  done

  if ((REPO_COUNT > 0)); then
    if ! helm repo update >/dev/null 2>&1; then
      printf '::error title=Helm repository update::helm repo update failed.\n'
      return 1
    fi
  fi

  for chart in "${charts[@]}"; do
    name="$(chart_release_name "${chart}")"

    printf '::group::helm %s\n' "${chart}"
    if ! render_chart "${chart}" "${name}"; then
      FAILURES+=("${chart}")
    fi
    printf '::endgroup::\n'
  done

  if ((${#FAILURES[@]} > 0)); then
    printf 'Helm validation failed for:\n' >&2
    printf '  - %s\n' "${FAILURES[@]}" >&2
    return 1
  fi

  printf '::group::kubeconform\n'
  run_kubeconform "${TEMP_DIR}/rendered"
  printf '::endgroup::\n'
}

main "$@"
