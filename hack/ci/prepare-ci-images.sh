#!/usr/bin/env bash
#
# Pull the host-side CI images through registry.rwx.im and retag them with
# their original names. kind and Docker Compose can then use the unchanged
# image references while every byte comes from the registry proxy.
#
# The containerd mirror handles workload images; this script handles the
# images that the host Docker daemon pulls before kind nodes exist.
set -euo pipefail

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
readonly SCRIPT_DIR
REPO_ROOT="$(git -C "${SCRIPT_DIR}" rev-parse --show-toplevel)"
readonly REPO_ROOT
readonly COMPOSE_FILE="${REPO_ROOT}/astrarium/compose.yaml"
readonly KIND_CONFIG="${REPO_ROOT}/e2e/kind.yaml"
REGISTRY="${REGISTRY:-registry.rwx.im}"
readonly REGISTRY
readonly PULL_ATTEMPTS=3

die() {
  printf '::error title=CI image preparation::%s\n' "$*" >&2
  exit 1
}

prefix_image() {
  local image="$1"
  local first

  if [[ "${image}" == "${REGISTRY}/"* ]]; then
    printf '%s\n' "${image}"
    return 0
  fi

  if [[ "${image}" != */* ]]; then
    printf '%s/docker.io/library/%s\n' "${REGISTRY}" "${image}"
    return 0
  fi

  first="${image%%/*}"
  if [[ "${first}" == *.* || "${first}" == *:* ]]; then
    printf '%s/%s\n' "${REGISTRY}" "${image}"
  else
    printf '%s/docker.io/%s\n' "${REGISTRY}" "${image}"
  fi
}

pull_and_tag() {
  local image="$1"
  local prefixed target attempt

  prefixed="$(prefix_image "${image}")"
  # Docker rejects digest-qualified references as `docker tag` targets.
  # Pulling the digest-qualified reference still verifies the manifest;
  # tagging the digest-free name records the matching repo digest locally so
  # Compose can resolve the original tag@digest or repo@digest reference.
  target="${image%@*}"
  printf 'Pulling %s as %s\n' "${prefixed}" "${image}"

  # The e2e matrix starts several app jobs at once, so a registry burst can
  # fail a pull that would succeed a moment later. Retry with backoff instead
  # of failing the whole app job.
  for ((attempt = 1; attempt <= PULL_ATTEMPTS; attempt++)); do
    if docker pull "${prefixed}"; then
      docker tag "${prefixed}" "${target}"
      return 0
    fi
    if ((attempt < PULL_ATTEMPTS)); then
      printf 'Retrying %s in %ss...\n' "${prefixed}" "$((attempt * 2))" >&2
      sleep "$((attempt * 2))"
    fi
  done

  die "cannot pull ${prefixed} after ${PULL_ATTEMPTS} attempts"
}

main() {
  local image kind_node_images
  local -A seen=()

  command -v docker >/dev/null 2>&1 || die "docker is required"

  kind_node_images="$(yq -r '.nodes[] | select(has("image")) | .image' "${KIND_CONFIG}")"
  [[ -n "${kind_node_images}" ]] || die "kind node images in e2e/kind.yaml are empty"

  while IFS= read -r image; do
    [[ -n "${image}" ]] || continue
    [[ -n "${seen[${image}]:-}" ]] && continue
    seen["${image}"]=1
    pull_and_tag "${image}"
  done < <(
    {
      yq -r '.services[] | select(has("image")) | .image' "${COMPOSE_FILE}"
      printf '%s\n' "${kind_node_images}"
    } | sort -u
  )
}

main "$@"
