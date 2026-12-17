# revendor

Keep vendored upstream manifests in step with their releases.

`revendor` is the Renovate-style updater for files this repository vendors
verbatim: Argo CD's install manifest and notifications catalog, the Prometheus
Operator bundle, Gateway API CRDs, the CloudNativePG operator and Barman
plugin, and the Sealed Secrets controller. Renovate can bump version strings;
it cannot replace a 4 MB manifest, rewrite a kustomization reference, and keep
the Prometheus Operator admission webhook's image and labels in step. `revendor`
does exactly that, with verification and a pull request per component or
configured update group.

## How it works

- `catalog.toml` declares each component: where the bytes come from, where they
  live, which files reference them, which hand-written files carry version pins,
  and which checks must pass. Optional `[[groups]]` tables bundle related
  components into one update pull request.
- `locks/<component>.toml` records the verified state: version, tag, the commit
  the tag resolved to, the digest of the bytes and where that digest came from,
  the immutable upstream reference (asset id or git blob), the file hash, and a
  human-owned `hold` flag.
- One lock per component keeps ungrouped update branches independent. A
  configured group intentionally combines its members on one branch and pull
  request.

```console
revendor check                 # offline: locks, files, references, inline pins
revendor outdated              # upstream versions and readiness
revendor plan argo-cd --latest # pure change set, no writes
revendor update argo-cd --to 3.6.5
revendor adopt sealed-secrets --to 0.36.6
revendor verify                # re-download and prove every lock
revendor publish --changeset /tmp/argo-cd.json
```

`check` is the CI gate; offline, it proves the locks, files, references, tags,
source kinds and git blob identities agree. The scheduled workflow also runs
`verify`, which re-downloads every locked artifact and proves the recorded
commit, source reference, digest and local file. `plan` writes a change set
(JSON) that `apply` and `publish` consume, so the bytes validated on the runner
are the bytes published.

## Caching

Upstream reads go through a shared cache keyed by the source platform and
repository identity, not by URL. Release listings, tag-to-commit resolutions,
issue-existence lookups and pull request state are per-run snapshots. Commits,
repository files, blobs and release assets are immutable and can be persisted.

The cache is in memory by default. Pass `--cache-dir PATH` to add a persistent
disk backend; `--no-cache` bypasses both reads and writes. `verify` always
bypasses the cache so it proves the upstream bytes rather than a cached copy.
Local runs can use a persistent cache; ephemeral CI jobs can leave it disabled.

## Verification

- Tags are resolved to an immutable commit; source files are downloaded by
  commit (via the contents and blobs APIs), never from a mutable tag or a CDN.
- Release assets are downloaded by immutable asset id with redirects disabled;
  each redirect hop must stay on GitHub's asset hosts. The download client is
  unauthenticated and capped at 64 MiB.
- The SHA-256 of the bytes must equal GitHub's release asset digest (or the
  digest recorded when GitHub reports none). For git-file sources, the git blob
  SHA-1 is recomputed.
- The catalog's assertions (expected image tags, headers, counts) must hold.
- CRD removals are refused: the operator applications run with `prune` and
  `selfHeal`, so a dropped CRD would delete every stored custom resource. Pass
  `--allow-crd-removal` only after confirming the stored resources are
  expendable.
- `verification.verified` is recorded; a regression from verified to unverified
  is refused.
- A release is only "ready" once its asset exists with a digest and is at least
  10 minutes old (`ready_after`), because upstreams upload assets minutes after
  publishing and sometimes publish replacements. Cooldown is off by default and
  can be enabled per component with `min_age`.
- A change set records the default-branch commit it was planned against.
  Publishing refuses when that commit moved, so a concurrent merge cannot be
  reverted by a stale plan.

What it cannot prove: build provenance. The upstream projects sign binaries, not
these YAML manifests; the tool anchors integrity to GitHub's asset digest and
the tag's commit.

## Policy

- `breaking = "major"` is the default, so 0.x minors are proposed automatically;
  set `breaking = "caret"` per component to treat the first non-zero component
  as breaking.
- Major bumps need `--allow-major` (the manual dispatch input).
- `hold = true` in a lock suppresses a component until a human clears it. The
  updater preserves it.
- An open human pull request with a `<component>/vX.Y.Z` branch in this
  repository makes the component "in flight"; the updater skips it instead of
  opening a duplicate. An open bot pull request already carrying the same
  target version is left untouched unless it has become conflicting (then its
  branch is regenerated) or `--refresh` is passed.

## Pull requests

Components can be grouped in `catalog.toml`:

```toml
[[groups]]
name = "argo-cd-release"
components = ["argo-cd", "argo-cd-notifications"]
```

Membership is explicit, flat, and each component belongs to at most one group.
Members keep their own locks and select their own targets. When planning a
group, held, current, unready or in-flight members are omitted; the remaining
eligible updates are composed against one base and validated together. Planning
a member by component name resolves to its group. Updates to a shared file are
staged sequentially in memory and emitted as one final write. The group uses
one `vendor/group/<name>` branch and pull request, with the combined validation
tasks in the body. An explicit `--to` target bypasses release cooldown and
readiness checks, but a grouped `--to` still omits held members and members
already at or past the requested version.

The scheduled `Revendor Updates` workflow runs `outdated`, then one job per
update unit (an ungrouped component or a group with an eligible update):
plan, apply, run the catalog's validation tasks (`validate:kustomize`,
`lint:yaml`), and publish. If the bot's open pull request has become
conflicting, the branch is regenerated from `main` instead of being skipped.
`plan` records the local `HEAD` as the change set base; `publish` refuses if
the default branch no longer matches, so plan and publish from an up-to-date
default-branch checkout. Publishing creates or updates one mutable
`vendor/<component>` or `vendor/group/<group>` branch and one pull request.
Component titles are `<component>: Update to vX.Y.Z`; group titles are
`<group>: Update to <tag>` when every update targets the same tag, or
`<group>: Update dependencies` otherwise. The body is generated from the
change set: versions, commit, digest, CRD and image deltas, line counts, and the
release notes for every version between the locked version and the target.
Upstream notes are parsed with comrak, raw HTML (including comments such as
`<!-- 1.28 -->`) is dropped, and the snippets are
rendered back as Markdown with mentions escaped, `#123` issue references
linked to the upstream repository only after their existence is verified in
batched GraphQL lookups, and full 40-character git hashes shortened and linked
to commits in the upstream repository. Long
notes are truncated at a line boundary if the body would exceed GitHub's pull
request limit.

Planning needs `REVENDOR_TOKEN`, a fine-grained personal access token that can
read public repositories (for upstream releases) and has Contents and Pull
requests write access to this repository, with no Workflows permission.
`GITHUB_TOKEN` cannot read other repositories. Publishing additionally needs
the `REVENDOR_PUBLISH` variable set to `true`; it starts unset so the scheduled
run only plans and validates until the maintainer enables writing. Pull
requests opened with `GITHUB_TOKEN` do not trigger CI, which is why the bot uses
a real token.

## Development

```console
mise run revendor:fmt
mise run revendor:clippy
mise run revendor:test
mise run revendor:build
mise run validate:vendored
```

Releases are cut with a `revendor-vX.Y.Z` tag. The shared `rust-release.yaml`
workflow derives the project from the tag and publishes
`revendor-<version>-<target>.tar.gz` for the `x86_64` and `aarch64`
`linux-gnu` and static `linux-musl` targets plus `SHA256SUMS`;
`setup-release-binary` with `binary: revendor` resolves the newest published
Revendor release at run time, verifies its checksum and build provenance
attestation, and caches it. Bump the workspace version and publish the
release; there is no version pin to update.

## Adding a component

1. Add a `[[components]]` block to `catalog.toml` with the source, path template,
   references, owned glob and validation tasks.
2. Run `revendor adopt <name> --to <current version>`; it refuses unless the
   committed file is byte-identical to upstream.
3. Run `revendor check` and open the pull request that adds the catalog entry,
   the lock and the file (if it is new).
