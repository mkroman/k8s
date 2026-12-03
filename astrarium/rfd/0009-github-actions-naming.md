---
authors: ["mkroman <173308+mkroman@users.noreply.github.com>"]
state: published
discussion: "https://github.com/mkroman/k8s/pull/462"
labels: [process, ci]
---

# RFD 0009: GitHub Actions naming

## Summary

Define one naming scheme for the GitHub Actions workflows in this repository:
workflow files, workflow display names, job IDs, job display names, matrix
jobs, reusable-workflow callers, steps, and run names. The scheme keeps the
Actions sidebar grouped by subject, makes the run graph and the pull-request
check list say what actually ran, and keeps status-check names unique and
stable.

The rules are normative for new and edited workflows. The accompanying change
applies them to the current twelve workflows. This RFD extends the CI and
release design in RFD 0006 with the naming rules that apply to those workflows.

The rules cover names only. They do not change triggers, permissions, caching,
action pins, or the checks themselves. Action names in `.github/actions/`
follow the same descriptive principle, but they are reviewed separately because
they are not workflow names.

## Motivation

GitHub exposes the same workflow in several places, and each place reads a
different field:

| UI surface | Field |
| --- | --- |
| Actions sidebar | Workflow `name`, or the file path when `name` is omitted |
| Workflow run header | Workflow `name` and the run name |
| Run job graph | Job `name`; a matrix is grouped as `Matrix: <job_id>` |
| Pull-request checks | Job `name` |
| Required status checks | Job `name` |
| Reusable workflow group | Caller job `name` as the parent heading, callee job names as children |

The repository's names grew one workflow at a time. Before this RFD:

- Casing was inconsistent: `Astrarium CI`, `Astrarium e2e`, `Astrarium
  release`, `Container images`, `Container image releases`, `Lint automation`,
  `Validate Grafana dashboards`, `Validate manifests`, and `Validate Vector
  config`. Lowercase acronyms and nouns made the sidebar look unfinished and
  split related workflows across different visual families.
- Job names were tool names (`actionlint`, `shellcheck`, `renovate config`,
  `zizmor`) or generic phrases (`Build and test`, `Plan matrix`, `App <name>`).
  A failing check did not say what had been validated without opening the run.
- The e2e matrix job used the ID `run`, so the run summary displayed `Matrix:
  run` instead of naming the thing being fanned out.
- `container-images-release.yaml` calls `container-images.yaml` as a reusable
  workflow. The caller and callee job names therefore appear as a nested
  hierarchy, not as independent jobs in a flat list.
- GitHub uses a job's display name as its status-check name. Duplicate job
  names across workflows make required checks ambiguous, and renaming a job can
  silently break branch protection. GitHub's documentation explicitly asks for
  unique job names when required status checks are used.
- Renaming a workflow file creates a new entry in the Actions sidebar and
  leaves the old one behind; GitHub identifies a workflow by its path. A file
  rename is therefore a visible repository change, not a private refactor.
- With no written convention, every new workflow would make the same choices
  again and drift further.

The current repository has no required status checks in its rulesets, so the
job-name migration is safe today. That is a property of the repository at the
time of writing, not a general assumption. It must be checked before any future
job rename.

## Guide-level explanation

### The scheme

| Surface | Rule | Example |
| --- | --- | --- |
| Workflow file | Lowercase kebab-case, subject or action plus stage, `.yaml` | `astrarium-e2e.yaml`, `validate-manifests.yaml` |
| Workflow `name` | Title Case `<Subject> <Stage>` or `<Verb> <Subject>` | `Astrarium E2E`, `Validate Manifests` |
| Workflow `run-name` | Unset by default; use the default PR title or commit message | No `run-name` field |
| Job ID | Lowercase kebab-case, short, role-based | `app`, `build`, `pin-digest` |
| Job `name` | Sentence-case phrase for the specific work, unique across all workflows | `Rust checks`, `Lint workflows` |
| Matrix job `name` | Include the matrix value and avoid repeating the workflow stage | `Test ${{ matrix.app }}` |
| Reusable caller `name` | Name the operation, not the callee or the workflow stage | `Publish ser2net` |
| Step `name` | Sentence case, verb-first | `Install Rust`, `Validate configuration` |

### Workflow names

A workflow name is a short title, not a sentence. Use Title Case and name the
subject before the stage:

- Product and artifact workflows use `<Subject> <Stage>`: `Astrarium CI`,
  `Astrarium E2E`, `Astrarium Release`, `Container Images`, `Container Images
  Release`, `Revendor CI`, `Revendor Release`, `Revendor Updates`.
- Validation workflows use `<Verb> <Subject>`: `Validate Automation`, `Validate
  Grafana Dashboards`, `Validate Manifests`, `Validate Vector Config`.

A subject-first name keeps the Astrarium and Revendor workflows together in the
sidebar. The verb-first validation names keep the validation workflows
together. The resulting families are:

- `Astrarium ...`
- `Container Images ...`
- `Revendor ...`
- `Validate ...`

Use acronyms as acronyms (`CI`, `E2E`, `YAML`) and brands as their owners write
them (`Grafana`, `GitHub`, `Renovate`, `Vector`, `Kustomize`, `Helm`,
`Astrarium`, `Revendor`, `ser2net`). Do not add decorative emoji, a trailing
period, or a leading `[tag]`; the sidebar is already narrow.

### Job names

A job name is a sentence-case phrase that names the specific work. The workflow
name already supplies the subject and stage, so the job name must not repeat
them. The pair should read as `<workflow> / <specific work>`:

- `Astrarium E2E / Test cert-manager`, not `Astrarium E2E / E2E cert-manager`.
- `Astrarium CI / Rust checks`, not `Astrarium CI / Build and test Astrarium`.
- `Container Images Release / Publish ser2net`, not
  `Container Images Release / Release ser2net`.

The job name still appears without the workflow in `gh pr checks` and in
required-status lists, so it must be understandable on its own. Include the
specific subject when the work alone is generic:

- `Rust checks`, not `Build and test`.
- `Revendor Rust checks`, not `Rust checks`, because the Astrarium workflow
  already publishes that check name.
- `Detect Astrarium changes`, not `Detect source changes`.
- `Plan app matrix`, not `Plan matrix`.
- `Plan vendored updates`, not `Plan updates`.
- `Test <app>`, not `E2E <app>` or `App <app>`.
- `Update <component>`, not `Update`.
- `Verify tag`, not `Verify release tag`.
- `Verify Revendor tag`, not `Verify tag`, for the same uniqueness reason.
- `Publish GitHub release`, not `Publish release`.
- `Publish Revendor release`, not `Publish release`.
- `Lint workflows`, not `actionlint`.
- `Lint shell scripts`, not `shellcheck`.
- `Validate Renovate config`, not `renovate config`.
- `Audit workflow security`, not `zizmor`.
- `Dashboard JSON`, not `Check Grafana dashboards`.
- `Lint YAML`, not `YAML syntax`.
- `Validate Kustomize`, not `Kustomize build`.
- `Validate Helm charts`, not `Helm templates`.
- `Vector contracts`, not `Check Vector config`.
- `Publish ser2net`, not `Release ser2net`.

Job names must be unique across all workflow files. Two workflows may both have
a `build` job ID, but their display names must differ. This is what makes a
required status check unambiguous.

### Matrix jobs

A matrix job is grouped in the run summary as `Matrix: <job_id>`. Use a short,
meaningful job ID, not `run`, `job`, `matrix`, or a number:

```yaml
jobs:
  app:
    name: Test ${{ matrix.app }}
    strategy:
      matrix: ${{ fromJSON(needs.plan.outputs.matrix) }}
```

The job ID is what the collapsed group title shows; the interpolated `name` is
what each expanded job and each check shows. Both must make sense on their own.

Interpolate the matrix value into `name`. Do not use a static name such as
`Test`, which would give every matrix entry the same check label. Keep matrix
values compact: a matrix value becomes part of a UI label, a check name, and a
log heading.

### Reusable workflows

A reusable workflow call is nested under the caller job. The caller job's
`name` becomes the parent heading, and the callee's jobs become the children:

```text
Publish ser2net                # caller job
  Build ser2net                # callee job
  Pin ser2net image digest     # callee job (skipped for tag releases)
```

Name the caller for the operation, not for the callee file or the workflow
stage: `Publish ser2net`, not `Call container-images` or `Reusable workflow`.
Keep the callee's job names self-describing because the same workflow also runs
directly on pull requests, pushes, and schedules. Do not duplicate the caller's
subject into every child unless it is needed when the child runs standalone; the
nesting already supplies the parent context.

Keep reusable nesting shallow. GitHub renders the hierarchy, but deeply nested
job names can be truncated in narrow viewports and in log headers.

### Workflow files

Workflow file names are lowercase kebab-case and end in `.yaml`. Use two to
four words that describe the subject and action:

- `astrarium-ci.yaml`
- `astrarium-e2e.yaml`
- `astrarium-release.yaml`
- `container-images.yaml`
- `container-images-release.yaml`
- `revendor-ci.yaml`
- `revendor-release.yaml`
- `revendor-updates.yaml`
- `validate-automation.yaml`
- `validate-grafana-dashboards.yaml`
- `validate-manifests.yaml`
- `validate-vector-config.yaml`

Prefer a specific subject to a generic `ci.yaml` once the repository has more
than one pipeline. Do not include the repository name; every workflow is in the
same repository. Do not use dates, version numbers, or the author's name in a
file name.

Renaming a workflow file is more expensive than renaming a display name:
GitHub keeps the old workflow in the Actions sidebar after the file is removed.
Rename a file only when the old name is misleading or does not match the
workflow's purpose. When a rename is worth it, follow the checklist in the
reference section.

### Run names

Leave `run-name` unset by default. GitHub then uses the pull-request title or
the commit message, which tells a reader what changed in that particular run.
A static `run-name` would replace useful per-run context with a repeated
workflow label.

Use `run-name` only when the default loses the subject, such as a scheduled
security rebuild or a tag-driven release whose commit message is not
descriptive. Keep the value short and deterministic, and do not duplicate the
workflow name. Do not put matrix values in `run-name`; job names already expose
them.

### Step names

Step names are sentence-case, verb-first descriptions of the action: `Install
Rust`, `Generate checksums`, `Validate configuration`. They are not status
checks, but they are the outline of the build log. Avoid a bare tool name when
the step's outcome is more useful: `Lint workflows`, not `actionlint`.

## Reference-level explanation

### What GitHub displays

- `name` at the top level is the workflow name in the Actions sidebar. If it is
  omitted, GitHub displays the workflow file path relative to the repository
  root. Every workflow in this repository sets it.
- `run-name` overrides the workflow run name in the run list. If it is omitted
  or whitespace, GitHub uses event-specific information: the pull-request title
  for a `pull_request` run, or the commit message for a `push` run.
- `jobs.<job_id>.name` is displayed in the GitHub UI. The job ID is used in
  workflow expressions, `needs`, and URLs; the display name is what users read.
- GitHub Actions creates checks, not commit statuses. The check run's name is
  the job display name. Required status checks in a branch protection rule or
  ruleset are matched against those names.
- A matrix is shown as `Matrix: <job_id>` in the run summary. The expanded jobs
  use their rendered `jobs.<job_id>.name`, including any matrix expression.
- A reusable workflow call is rendered as a parent job named by the caller's
  `jobs.<job_id>.name`. The callee's jobs are nested under that parent. Deeply
  nested job names can be truncated in narrow viewports and log headers.
- A workflow file rename creates a new Actions entry. The old entry remains
  after the file is deleted. GitHub has no public API to delete a workflow
  definition; disable the leftover entry in the Actions UI or with the
  workflow-disable API after the rename merges.
- Path filters are evaluated against the commit diff. A renamed workflow file
  does not run unless its own `paths` filter is updated to include the new
  path, and checks for a filtered workflow can remain pending when they are
  required.

### Casing rules

**Title Case** for workflow names:

- Capitalize the first and last words and all principal words.
- Lowercase articles, coordinating conjunctions, and short prepositions unless
  they are the first or last word.
- Preserve acronyms and product spellings.

Examples: `Astrarium CI`, `Astrarium E2E`, `Astrarium Release`, `Container
Images`, `Container Images Release`, `Revendor CI`, `Revendor Release`,
`Revendor Updates`, `Validate Automation`, `Validate Grafana Dashboards`,
`Validate Manifests`, `Validate Vector Config`.

**Sentence case** for job names, step names, and `run-name` values:

- Capitalize the first word, proper nouns, and acronyms.
- Lowercase every other word.

Examples: `Rust checks`, `Detect Astrarium changes`, `Plan app matrix`,
`Plan vendored updates`, `Build <target>`, `Build Revendor <target>`,
`Verify tag`, `Verify Revendor tag`, `Publish GitHub release`, `Publish Revendor
release`, `Lint workflows`, `Lint shell scripts`, `Validate Renovate config`,
`Audit workflow security`, `Dashboard JSON`, `Lint YAML`, `Validate Kustomize`,
`Validate Helm charts`, `Validate vendored manifests`, `Vector contracts`.

Acronyms and literals stay as written: `CI`, `E2E`, `YAML`, `GitHub`,
`Grafana`, `Renovate`, `Kustomize`, `Helm`, `Vector`, `Astrarium`, `Revendor`,
`ser2net`, `x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu`. `ser2net` is
lowercase in the project's own documentation; do not title-case it.

Keep workflow names to four words or fewer and job names to six words or fewer.
If a name needs more, put the detail in the step names or the job summary. The
Actions sidebar and check list truncate long names.

### Uniqueness and status checks

The invariant is:

> No two job display names in `.github/workflows/` are equal after expressions
> and matrix values are rendered.

Workflow display names should also be unique. Duplicate workflow names do not
affect status checks, but they make the sidebar and the run history ambiguous.

The job ID is not part of the status-check name. Renaming a job ID is safe for
branch protection, but it still requires updating every `needs`, `outputs`,
`jobs.<id>` expression, and documentation reference. Renaming a job display
name changes the check name and is not safe when that name is required.

Before renaming any job display name:

1. Check branch protection and repository rulesets. In this repository the
   ruleset with required status checks is queried with:

   ```bash
   gh api repos/mkroman/k8s/rulesets
   gh api "repos/mkroman/k8s/rulesets/<id>"
   ```

   If any required status check is configured, update it in the same change or
   keep the old job name.
2. Search for the old name in workflows, documentation, and scripts.
3. Update the job name and any required status check together.

At the time of writing, the `PR before merge` ruleset has an empty
`required_status_checks` list. That is why the rename in the accompanying
change is safe.

### Rename checklist

For a workflow file rename:

1. Check required status checks and `workflow_run` references.
2. `git mv .github/workflows/old.yaml .github/workflows/new.yaml`.
3. Update the top-level `name`.
4. Update the file's own `paths` and `paths-ignore` entries so it still runs
   when its definition changes.
5. Update reusable `uses:` paths, `workflow_run.workflows` entries, badges,
   documentation, and scripts.
6. Grep the repository for the old file name and the old display name.
7. Run `mise run lint` and `mise run validate`.
8. After merge, disable the old workflow entry in the Actions sidebar or with
   the workflow-disable API.

For a job rename:

1. Check required status checks.
2. Rename the display name.
3. Rename the job ID only when it is misleading; update `needs` and outputs.
4. Update any matrix group ID expectations, step summaries, and docs.
5. Re-run the workflow on a pull request and check the nested run graph and
   the checks list.

### Current mapping

The accompanying change applies this mapping. It is the canonical name set for
the current repository. `E2E required` aggregates the e2e jobs and is the only
stable e2e check suitable for a required-status list.

| File | Workflow name | Job IDs | Job display names |
| --- | --- | --- | --- |
| `astrarium-ci.yaml` | Astrarium CI | `check` | Rust checks |
| `astrarium-e2e.yaml` | Astrarium E2E | `changes`, `build`, `plan`, `app`, `required` | Detect Astrarium changes; Build Astrarium; Plan app matrix; Test `<app>`; E2E required |
| `astrarium-release.yaml` | Astrarium Release | `verify`, `build`, `release` | Verify tag; Build `<target>`; Publish GitHub release |
| `container-images.yaml` | Container Images | `build`, `pin-digest` | Build ser2net; Pin ser2net image digest |
| `container-images-release.yaml` | Container Images Release | `ser2net` | Publish ser2net |
| `revendor-ci.yaml` | Revendor CI | `revendor` | Revendor Rust checks |
| `revendor-release.yaml` | Revendor Release | `verify`, `build`, `release` | Verify Revendor tag; Build Revendor `<target>`; Publish Revendor release |
| `revendor-updates.yaml` | Revendor Updates | `plan`, `component` | Plan vendored updates; Update `<component>` |
| `validate-automation.yaml` | Validate Automation | `actionlint`, `shellcheck`, `renovate`, `zizmor` | Lint workflows; Lint shell scripts; Validate Renovate config; Audit workflow security |
| `validate-grafana-dashboards.yaml` | Validate Grafana Dashboards | `dashboards` | Dashboard JSON |
| `validate-manifests.yaml` | Validate Manifests | `yaml`, `kustomize`, `helm`, `vendored` | Lint YAML; Validate Kustomize; Validate Helm charts; Validate vendored manifests |
| `validate-vector-config.yaml` | Validate Vector Config | `vector-config` | Vector contracts |

The two file renames in this mapping are `lint-ci.yaml` to
`validate-automation.yaml` and `validate-dashboards.yaml` to
`validate-grafana-dashboards.yaml`. Both names were less specific than the
display names: `lint-ci` did not say what it validated, and
`validate-dashboards` did not say which dashboards.

### Enforcement

`jactionlint` and `actionlint` validate syntax and expressions, not naming.
Naming is enforced in review for now. If drift becomes a problem, a small
repository check can parse the workflow YAML and assert:

- every workflow has a `name`;
- workflow names are Title Case and unique;
- job display names are unique across all files;
- job IDs used by matrices are not `run`, `job`, or `matrix`;
- file names are lowercase kebab-case and match their self-referencing path
  filters.

That check is deliberately not part of this RFD's implementation; it should be
added only if the manual convention proves insufficient.

## Drawbacks

- Renaming job display names changes the labels in pull-request checks. Anyone
  who filters by the old check name must update their bookmarks, scripts, or
  required-check configuration.
- Renaming workflow files leaves stale entries in the Actions sidebar. GitHub
  does not remove them automatically, so cleanup is a manual or API operation.
- Title Case workflow names and sentence-case job names are a house style. New
  contributors must learn it; a different team might reasonably choose the
  opposite.
- Globally unique job names can become longer. The subject prefix that removes
  ambiguity also makes some names wordier than a local name would be.
- Matrix names interpolate expressions. A typo in a matrix key produces an
  ugly literal in the UI; a static name hides the mistake. The workflow tests
  and the matrix values must be kept correct.
- Workflow names and file names can drift. The checklist and, eventually, a
  lint check are the guardrails.

## Rationale and alternatives

**Alternative: one `CI`, one `Release`, one `Validate` workflow.**
Rejected. The repository has several independent subjects: the Astrarium Rust
workspace, the container images, the manifests and charts, the dashboards, and
the Vector configuration. A single pipeline would either run unrelated checks
on every change or hide the subject behind job names.

**Alternative: omit `name` and let GitHub show the file path.**
Rejected. Paths are noisy, mix directories into the label, and do not produce
the subject families that make the sidebar scannable. The explicit `name` is
also what a reader expects to see in the run header.

**Alternative: stage-first names such as `CI: Astrarium` and `Release:
Astrarium`.**
Rejected. It groups workflows by stage rather than by subject, splitting the
three Astrarium workflows across the sidebar. The repository is artifact-centric
and has only one of each stage per subject, so subject-first is the better
default. Validation workflows keep the verb first because they read as actions.

**Alternative: keep tool names as job names.**
Rejected. `actionlint`, `shellcheck`, and `zizmor` describe the tools, not the
outcome. A check list is read by people who want to know what failed, not which
binary was invoked. Sentences such as `Lint workflows` and `Audit workflow
security` are both more useful and unique.

**Alternative: Title Case job names.**
Rejected. GitHub's own starter workflows and many mature repositories use
sentence-case phrases for job and step names. Sentence case is easier to scan in
a dense check list and avoids capitalizing every minor word. Workflow names
remain Title Case because they are titles.

**Alternative: rename every workflow file to exactly match the display name.**
Rejected. The existing Astrarium and container-image file names already match
their subjects and stages. Renaming them would create stale sidebar entries for
no gain. Only `lint-ci.yaml` and `validate-dashboards.yaml` were materially
vague.

**Alternative: set `run-name` on every workflow.**
Rejected. The default PR title or commit message is the most useful per-run
context. A static `run-name` would replace it with repeated workflow text and
make the run list harder to scan.

**Alternative: namespace every job name, for example `Astrarium / Build and
test`.**
Rejected. The workflow name already provides the group in the checks UI, and
the slash adds width to every check. Globally unique subject-specific names are
enough.

## Prior art

- [GitHub's workflow syntax documentation][workflow-syntax] defines `name`,
  `run-name`, and `jobs.<job_id>.name`, and states that the workflow name
  appears in the Actions tab and the job name appears in the UI.
- [GitHub's protected-branch documentation][protected-branches] asks for unique
  job names across workflows so required status checks are unambiguous.
- [GitHub's starter workflows][starter-workflows] use names such as `Node.js CI`
  and `Docker Image CI`, and descriptive sentences such as `Mark stale issues
  and pull requests`.
- [Grafana's repository][grafana-workflow] uses Title Case workflow names such
  as `Backend Unit Tests` and `Build Go (matrix)`, with sentence-case job names
  such as `Detect whether code changed`.
- [Rust's repository][rust-ci] uses a single `CI` workflow because it has one
  build subject. That is a valid choice for one subject, not for this
  repository's several independent ones.
- The [GitHub blog's workflow introduction][github-blog] recommends descriptive
  names that tell a reader what a workflow does at a glance.

[workflow-syntax]: https://docs.github.com/en/actions/reference/workflows-and-actions/workflow-syntax
[protected-branches]: https://docs.github.com/en/repositories/configuring-branches-and-merges-in-your-repository/managing-protected-branches/about-protected-branches
[starter-workflows]: https://github.com/actions/starter-workflows
[grafana-workflow]: https://github.com/grafana/grafana/blob/main/.github/workflows/backend-unit-tests.yml
[rust-ci]: https://github.com/rust-lang/rust/blob/main/.github/workflows/ci.yml
[github-blog]: https://github.blog/developer-skills/github/github-for-beginners-getting-started-with-github-actions/

## Unresolved questions

- **Deferred:** should a repository check enforce workflow and job naming? The
  manual review is sufficient for the current number of workflows; add a check
  if names drift.
- **Deferred:** should the release workflows set `run-name` to include the tag?
  The default commit message is currently acceptable, and a tag is already
  visible in the run metadata.
- **Deferred:** how should stale workflow entries be retired after a file
  rename? GitHub offers disable, not delete. The operational answer is to
  disable the old entry after merge; no code change can remove it.
- **Deferred:** should the validation workflows use noun-first names such as
  `Manifest Validation`? The verb-first form matches the action and reads
  better in the sidebar; no change is planned.
- **Deferred:** should job names include the workflow subject as a prefix even
  when the job is already unique? The current names are unique; prefixes would
  add width for no benefit.

## Future possibilities

- Add `hack/ci/check-workflow-names.sh` or a small Python validator that
  enforces the invariants above in CI.
- Generate the current mapping table from the workflow files so the
  documentation cannot drift.
- Add `run-name` to tag or scheduled workflows if the default commit message
  proves unhelpful in practice.
- Revisit the naming scheme if the repository gains another product subject;
  the subject-first family rule extends naturally, but the sidebar should be
  reviewed again at that point.
