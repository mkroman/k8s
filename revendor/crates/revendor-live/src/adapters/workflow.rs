//! Workflow `env` image-reference adapter.

use crate::digest::Digest;
use crate::edit::{EditOutcome, SpanEdit};
use crate::error::LiveError;
use crate::oci::{ImageTag, ImageUpdate, OciReference};
use crate::validation::valid_env_name;
use crate::yaml::{Mapping, Node, ScalarNode, YamlDocument};

use super::{
    apply_verified, child, expect_mapping, expect_sequence, optional_child, parse_yaml,
    scalar_edit, scalar_from_node, stage_edits, updated_image, yaml_diagnostic,
};

/// A request to update an image reference in workflow `env` variables.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkflowImageEnvRequest {
    /// Repository-relative workflow path used in diagnostics.
    pub file: String,
    /// Workflow, job, or step scope that owns the `env` mapping.
    pub scope: WorkflowEnvScope,
    /// Shape of the managed environment variables.
    pub layout: WorkflowEnvLayout,
    /// Desired tag/digest pin policy.
    pub update: ImageUpdate,
}

/// Which workflow scope owns the target `env` mapping.
///
/// The variants mirror dependency-lock workflow scopes (`Workflow`,
/// `Job { job }`, and `Step { job, step }`). Step lookup is scoped to the
/// named job and resolves a unique step by `id` or `name` within that job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkflowEnvScope {
    /// Top-level workflow `env`.
    Workflow,
    /// `jobs.<job>.env`.
    Job {
        /// Job identifier.
        job: String,
    },
    /// `jobs.<job>.steps[].env` for the unique step in that job whose `id`
    /// or `name` equals `step`.
    Step {
        /// Job identifier containing the step.
        job: String,
        /// Step `id` or `name` within the job.
        step: String,
    },
}

/// Environment variable layout for a workflow image pin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkflowEnvLayout {
    /// One variable containing the complete reference.
    Single {
        /// Variable holding the full image reference.
        image_env: String,
    },
    /// One variable holding `repository` or `repository:tag` plus a digest
    /// variable holding `sha256:...`.
    SplitImageDigest {
        /// Variable holding the image repository and optional tag.
        image_env: String,
        /// Variable holding the `sha256:...` digest.
        digest_env: String,
    },
    /// Separate repository, tag, and digest variables.
    ///
    /// The repository variable holds only `registry/repository`, the tag
    /// variable holds only the tag, and the digest variable holds the full
    /// `sha256:...` digest token. An update must leave both a tag and a digest.
    SplitRepositoryTagDigest {
        /// Variable holding the repository (registry/repository).
        repository_env: String,
        /// Variable holding the tag without a leading colon.
        tag_env: String,
        /// Variable holding the `sha256:...` digest.
        digest_env: String,
    },
}

impl WorkflowEnvLayout {
    fn names(&self) -> Vec<String> {
        match self {
            Self::Single { image_env } => vec![image_env.clone()],
            Self::SplitImageDigest {
                image_env,
                digest_env,
            } => vec![image_env.clone(), digest_env.clone()],
            Self::SplitRepositoryTagDigest {
                repository_env,
                tag_env,
                digest_env,
            } => vec![repository_env.clone(), tag_env.clone(), digest_env.clone()],
        }
    }
}

/// Typed values observed by [`workflow_image_env`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkflowImageEnvObserved {
    /// Scope locator, such as `workflow` or `jobs.kind.steps[3]`.
    pub scope_locator: String,
    /// `env` mapping locator.
    pub env_locator: String,
    /// Reference assembled from the environment before the edit.
    pub before: OciReference,
    /// Reference assembled from the environment after the edit.
    pub after: OciReference,
}

/// Updates a workflow `env` image pin in one scope and layout.
///
/// Narrower scopes that redefine any managed environment variable are rejected
/// as shadowing; template expressions and non-scalar values are rejected.
///
/// # Errors
///
/// Returns a [`LiveError`] diagnostic for missing/ambiguous scopes, shadowing,
/// unsupported YAML shapes, or codec/shape errors.
pub fn workflow_image_env(
    source: &str,
    request: &WorkflowImageEnvRequest,
) -> Result<EditOutcome<WorkflowImageEnvObserved>, LiveError> {
    let file = &request.file;
    validate_layout(file, &request.layout)?;
    let document = parse_yaml(file, "workflow env", source)?;
    let target = locate_env(&document, file, &request.scope)?;
    ensure_not_shadowed(&document, file, &request.scope, &request.layout.names())?;
    let resolved = resolve_scalars(file, &target.env_locator, target.node, &request.layout)?;
    let current = assemble_reference(file, &target.env_locator, &resolved)?;
    let after = updated_image(file, &target.env_locator, &current, &request.update)?;
    let (edits, expected) = plan_layout_edits(
        &document,
        file,
        &target,
        &request.layout,
        &resolved,
        &after,
        &request.update,
    )?;
    let edit_set = stage_edits(file, &target.env_locator, source, edits)?;
    let edited = apply_verified(file, &target.env_locator, &edit_set)?;
    verify_edited(
        file,
        &request.scope,
        &edited,
        &expected,
        &target.env_locator,
    )?;
    Ok(EditOutcome {
        observed: WorkflowImageEnvObserved {
            scope_locator: target.scope_locator,
            env_locator: target.env_locator,
            before: current,
            after,
        },
        edits: edit_set,
    })
}

fn validate_layout(file: &str, layout: &WorkflowEnvLayout) -> Result<(), LiveError> {
    let names = layout.names();
    for name in &names {
        if !valid_env_name(name) {
            return Err(LiveError::new(
                file,
                "env",
                "environment variable names matching [A-Za-z_][A-Za-z0-9_]*",
                format!("invalid env var name {name:?}"),
            ));
        }
    }
    for (index, name) in names.iter().enumerate() {
        if names[..index].iter().any(|other| other == name) {
            return Err(LiveError::new(
                file,
                "env",
                "distinct environment variable names for each layout slot",
                format!("duplicate env var name {name:?}"),
            ));
        }
    }
    Ok(())
}

struct LocatedEnv<'a> {
    node: &'a Node,
    scope_locator: String,
    env_locator: String,
}

const fn workflow_root<'a>(document: &'a YamlDocument<'_>) -> &'a Node {
    document.root_node()
}

fn locate_job<'a>(
    document: &'a YamlDocument<'_>,
    file: &str,
    name: &str,
) -> Result<(&'a Node, String), LiveError> {
    let root = workflow_root(document);
    let jobs = child(root, file, "workflow", "jobs", "jobs")?;
    let job_locator = format!("jobs.{name}");
    let job = child(jobs, file, "jobs", &job_locator, name)?;
    Ok((job, job_locator))
}

fn locate_env<'a>(
    document: &'a YamlDocument<'_>,
    file: &str,
    scope: &WorkflowEnvScope,
) -> Result<LocatedEnv<'a>, LiveError> {
    let root = workflow_root(document);
    match scope {
        WorkflowEnvScope::Workflow => {
            let node = child(root, file, "workflow", "env", "env")?;
            Ok(LocatedEnv {
                node,
                scope_locator: "workflow".to_owned(),
                env_locator: "env".to_owned(),
            })
        }
        WorkflowEnvScope::Job { job } => {
            let (job, job_locator) = locate_job(document, file, job)?;
            let env_locator = format!("{job_locator}.env");
            let node = child(job, file, &job_locator, &env_locator, "env")?;
            Ok(LocatedEnv {
                node,
                scope_locator: job_locator,
                env_locator,
            })
        }
        WorkflowEnvScope::Step { job, step } => {
            let (job_node, job_locator) = locate_job(document, file, job)?;
            let (step_node, step_locator) = locate_step(job_node, file, &job_locator, step)?;
            let env_locator = format!("{step_locator}.env");
            let node = child(step_node, file, &step_locator, &env_locator, "env")?;
            Ok(LocatedEnv {
                node,
                scope_locator: step_locator,
                env_locator,
            })
        }
    }
}

fn step_field_matches(
    field: &str,
    node: &Node,
    file: &str,
    locator: &str,
    requested: &str,
) -> Result<bool, LiveError> {
    if field == "name"
        && let crate::yaml::NodeKind::Scalar(data) = &node.kind
        && crate::validation::contains_expression(&data.value)
    {
        // Step names in real workflows commonly contain expressions. Such a
        // name cannot match a literal requested step name and must not block
        // selecting another step in the same job.
        return Ok(false);
    }
    let scalar = scalar_from_node(node, file, locator)?;
    Ok(scalar.value == requested)
}

fn locate_step<'a>(
    job: &'a Node,
    file: &str,
    job_locator: &str,
    requested: &str,
) -> Result<(&'a Node, String), LiveError> {
    let steps_locator = format!("{job_locator}.steps");
    let steps_node = child(job, file, job_locator, &steps_locator, "steps")?;
    let steps = expect_sequence(steps_node, file, &steps_locator)?;
    let mut matching_steps: Vec<(&'a Node, String)> = Vec::new();
    for (index, step) in steps.items.iter().enumerate() {
        let step_index_locator = format!("{steps_locator}[{index}]");
        let mapping = expect_mapping(step, file, &step_index_locator)?;
        let mut is_match = false;
        for field in ["id", "name"] {
            let Some(entry) = mapping.entry(field) else {
                continue;
            };
            if entry.merge {
                return Err(LiveError::new(
                    file,
                    format!("{step_index_locator}.{field}"),
                    "ordinary step identity field",
                    "merge key <<",
                ));
            }
            let field_locator = format!("{step_index_locator}.{field}");
            if step_field_matches(field, &entry.value, file, &field_locator, requested)? {
                is_match = true;
                break;
            }
        }
        if is_match {
            matching_steps.push((step, step_index_locator));
        }
    }
    match matching_steps.as_slice() {
        [] => Err(LiveError::new(
            file,
            &steps_locator,
            format!("one step with id or name {requested:?} in {job_locator}"),
            "no matching step",
        )),
        [(step, matched_locator)] => Ok((*step, matched_locator.clone())),
        many => Err(LiveError::new(
            file,
            &steps_locator,
            format!("exactly one step with id or name {requested:?} in {job_locator}"),
            format!("{} matching steps", many.len()),
        )),
    }
}

fn ensure_not_shadowed(
    document: &YamlDocument<'_>,
    file: &str,
    scope: &WorkflowEnvScope,
    managed: &[String],
) -> Result<(), LiveError> {
    let root = workflow_root(document);
    match scope {
        WorkflowEnvScope::Workflow => {
            let Some(jobs) = optional_child(root, file, "workflow", "jobs")? else {
                return Ok(());
            };
            let jobs_entry_map = expect_mapping(jobs, file, "jobs")?;
            for entry in &jobs_entry_map.entries {
                let job_locator = format!("jobs.{}", entry.key);
                check_env_override(
                    &entry.value,
                    file,
                    &job_locator,
                    &format!("{job_locator}.env"),
                    managed,
                )?;
                let job_section = expect_mapping(&entry.value, file, &job_locator)?;
                if let Some(steps_node) = job_section.entry("steps").map(|entry| &entry.value) {
                    let steps_locator = format!("{job_locator}.steps");
                    let steps = expect_sequence(steps_node, file, &steps_locator)?;
                    for (index, step) in steps.items.iter().enumerate() {
                        let step_index_locator = format!("{steps_locator}[{index}]");
                        check_env_override(
                            step,
                            file,
                            &step_index_locator,
                            &format!("{step_index_locator}.env"),
                            managed,
                        )?;
                    }
                }
            }
            Ok(())
        }
        WorkflowEnvScope::Job { job } => {
            let (job, job_locator) = locate_job(document, file, job)?;
            let job_section = expect_mapping(job, file, &job_locator)?;
            if let Some(steps_node) = job_section.entry("steps").map(|entry| &entry.value) {
                let steps_locator = format!("{job_locator}.steps");
                let steps = expect_sequence(steps_node, file, &steps_locator)?;
                for (index, step) in steps.items.iter().enumerate() {
                    let step_index_locator = format!("{steps_locator}[{index}]");
                    check_env_override(
                        step,
                        file,
                        &step_index_locator,
                        &format!("{step_index_locator}.env"),
                        managed,
                    )?;
                }
            }
            Ok(())
        }
        WorkflowEnvScope::Step { .. } => Ok(()),
    }
}

fn check_env_override(
    node: &Node,
    file: &str,
    node_locator: &str,
    env_locator: &str,
    managed: &[String],
) -> Result<(), LiveError> {
    let mapping = expect_mapping(node, file, node_locator)?;
    let Some(env_node) = mapping.entry("env").map(|entry| &entry.value) else {
        return Ok(());
    };
    let env_mapping = expect_mapping(env_node, file, env_locator)?;
    for name in managed {
        if env_mapping.entry(name).is_some() {
            return Err(LiveError::new(
                file,
                format!("{env_locator}.{name}"),
                "no narrower env override shadowing the edited scope",
                format!("managed env var {name:?} is redefined here"),
            ));
        }
    }
    Ok(())
}

struct ResolvedScalars {
    image: ScalarNode,
    image_locator: String,
    digest: Option<ScalarNode>,
    digest_locator: Option<String>,
    repository: Option<ScalarNode>,
    repository_locator: Option<String>,
    tag: Option<ScalarNode>,
    tag_locator: Option<String>,
}

fn required_scalar(
    mapping: &Mapping,
    file: &str,
    env_locator: &str,
    name: &str,
) -> Result<(ScalarNode, String), LiveError> {
    let locator = format!("{env_locator}.{name}");
    let Some(entry) = mapping.entry(name) else {
        return Err(LiveError::new(
            file,
            &locator,
            format!("environment variable {name:?}"),
            "missing",
        ));
    };
    if entry.merge {
        return Err(LiveError::new(
            file,
            &locator,
            "ordinary environment variable entry",
            "merge key <<",
        ));
    }
    let scalar = scalar_from_node(&entry.value, file, &locator)?;
    Ok((scalar, locator))
}

fn resolve_scalars(
    file: &str,
    env_locator: &str,
    env_node: &Node,
    layout: &WorkflowEnvLayout,
) -> Result<ResolvedScalars, LiveError> {
    let mapping = expect_mapping(env_node, file, env_locator)?;
    match layout {
        WorkflowEnvLayout::Single { image_env } => {
            let (image, image_locator) = required_scalar(mapping, file, env_locator, image_env)?;
            Ok(ResolvedScalars {
                image,
                image_locator,
                digest: None,
                digest_locator: None,
                repository: None,
                repository_locator: None,
                tag: None,
                tag_locator: None,
            })
        }
        WorkflowEnvLayout::SplitImageDigest {
            image_env,
            digest_env,
        } => {
            let (image, image_locator) = required_scalar(mapping, file, env_locator, image_env)?;
            let (digest, digest_locator) = required_scalar(mapping, file, env_locator, digest_env)?;
            Ok(ResolvedScalars {
                image,
                image_locator,
                digest: Some(digest),
                digest_locator: Some(digest_locator),
                repository: None,
                repository_locator: None,
                tag: None,
                tag_locator: None,
            })
        }
        WorkflowEnvLayout::SplitRepositoryTagDigest {
            repository_env,
            tag_env,
            digest_env,
        } => {
            let (repository, repository_locator) =
                required_scalar(mapping, file, env_locator, repository_env)?;
            let (tag, tag_locator) = required_scalar(mapping, file, env_locator, tag_env)?;
            let (digest, digest_locator) = required_scalar(mapping, file, env_locator, digest_env)?;
            Ok(ResolvedScalars {
                image: ScalarNode {
                    value: String::new(),
                    style: repository.style,
                    raw_span: repository.raw_span,
                    value_span: repository.value_span,
                },
                image_locator: repository_locator.clone(),
                digest: Some(digest),
                digest_locator: Some(digest_locator),
                repository: Some(repository),
                repository_locator: Some(repository_locator),
                tag: Some(tag),
                tag_locator: Some(tag_locator),
            })
        }
    }
}

fn parse_reference(file: &str, locator: &str, value: &str) -> Result<OciReference, LiveError> {
    OciReference::parse(value)
        .map_err(|error| LiveError::new(file, locator, "OCI image reference", error.to_string()))
}

fn parse_digest(file: &str, locator: &str, value: &str) -> Result<Digest, LiveError> {
    Digest::parse(value)
        .map_err(|error| LiveError::new(file, locator, "sha256 OCI digest", error.to_string()))
}

fn parse_tag(file: &str, locator: &str, value: &str) -> Result<ImageTag, LiveError> {
    ImageTag::parse(value)
        .map_err(|error| LiveError::new(file, locator, "OCI image tag", error.to_string()))
}

fn assemble_reference(
    file: &str,
    env_locator: &str,
    resolved: &ResolvedScalars,
) -> Result<OciReference, LiveError> {
    if let Some(repository) = &resolved.repository {
        let repository_locator = resolved
            .repository_locator
            .as_deref()
            .unwrap_or(env_locator);
        let base = parse_reference(file, repository_locator, &repository.value)?;
        if base.tag().is_some() || base.digest().is_some() {
            return Err(LiveError::new(
                file,
                repository_locator,
                "repository variable holding only registry/repository",
                format!("{:?}", repository.value),
            ));
        }
        let tag_scalar = resolved.tag.as_ref().ok_or_else(|| {
            LiveError::new(
                file,
                env_locator,
                "tag variable in repository+tag+digest layout",
                "missing",
            )
        })?;
        let tag_locator = resolved.tag_locator.as_deref().unwrap_or(env_locator);
        let tag = parse_tag(file, tag_locator, &tag_scalar.value)?;
        let digest_scalar = resolved.digest.as_ref().ok_or_else(|| {
            LiveError::new(
                file,
                env_locator,
                "digest variable in repository+tag+digest layout",
                "missing",
            )
        })?;
        let digest_locator = resolved.digest_locator.as_deref().unwrap_or(env_locator);
        let digest = parse_digest(file, digest_locator, &digest_scalar.value)?;
        return Ok(base.with_tag(tag).with_digest(digest));
    }
    let image = parse_reference(file, &resolved.image_locator, &resolved.image.value)?;
    if let Some(digest_scalar) = &resolved.digest {
        if image.digest().is_some() {
            return Err(LiveError::new(
                file,
                &resolved.image_locator,
                "image variable without an embedded digest when digest_env is separate",
                format!("{:?}", image.render_full()),
            ));
        }
        let digest_locator = resolved.digest_locator.as_deref().unwrap_or(env_locator);
        let digest = parse_digest(file, digest_locator, &digest_scalar.value)?;
        Ok(image.with_digest(digest))
    } else {
        Ok(image)
    }
}

struct PlannedEnvEdit {
    var_name: String,
    replacement: String,
}

struct EnvPlan<'doc, 'src> {
    document: &'doc YamlDocument<'src>,
    file: &'doc str,
    env_locator: &'doc str,
    edits: Vec<SpanEdit>,
    expected: Vec<PlannedEnvEdit>,
}

impl<'doc, 'src> EnvPlan<'doc, 'src> {
    const fn new(
        document: &'doc YamlDocument<'src>,
        file: &'doc str,
        env_locator: &'doc str,
    ) -> Self {
        Self {
            document,
            file,
            env_locator,
            edits: Vec::new(),
            expected: Vec::new(),
        }
    }

    fn add(
        &mut self,
        var_name: &str,
        scalar: &ScalarNode,
        new_value: String,
    ) -> Result<(), LiveError> {
        if let Some(edit) = scalar_edit(
            self.document,
            self.file,
            &scalar_locator(self.env_locator, var_name),
            scalar,
            &new_value,
        )? {
            self.edits.push(edit);
        }
        self.expected.push(PlannedEnvEdit {
            var_name: var_name.to_owned(),
            replacement: new_value,
        });
        Ok(())
    }

    fn add_unchanged(&mut self, var_name: &str, scalar: &ScalarNode) {
        self.expected.push(PlannedEnvEdit {
            var_name: var_name.to_owned(),
            replacement: scalar.value.clone(),
        });
    }

    fn finish(self) -> (Vec<SpanEdit>, Vec<PlannedEnvEdit>) {
        (self.edits, self.expected)
    }
}

fn plan_layout_edits(
    document: &YamlDocument<'_>,
    file: &str,
    target: &LocatedEnv<'_>,
    layout: &WorkflowEnvLayout,
    resolved: &ResolvedScalars,
    after: &OciReference,
    update: &ImageUpdate,
) -> Result<(Vec<SpanEdit>, Vec<PlannedEnvEdit>), LiveError> {
    let mut plan = EnvPlan::new(document, file, &target.env_locator);
    match layout {
        WorkflowEnvLayout::Single { image_env } => {
            plan.add(image_env, &resolved.image, after.render_full())?;
        }
        WorkflowEnvLayout::SplitImageDigest {
            image_env,
            digest_env,
        } => {
            plan_split_image_digest(&mut plan, image_env, digest_env, resolved, after, update)?;
        }
        WorkflowEnvLayout::SplitRepositoryTagDigest {
            repository_env,
            tag_env,
            digest_env,
        } => {
            plan_split_repository_tag_digest(
                &mut plan,
                repository_env,
                tag_env,
                digest_env,
                resolved,
                after,
                update,
            )?;
        }
    }
    Ok(plan.finish())
}

fn plan_split_image_digest(
    plan: &mut EnvPlan<'_, '_>,
    image_env: &str,
    digest_env: &str,
    resolved: &ResolvedScalars,
    after: &OciReference,
    update: &ImageUpdate,
) -> Result<(), LiveError> {
    let digest = after.digest().ok_or_else(|| {
        LiveError::new(
            plan.file,
            plan.env_locator,
            "split image+digest layout with a digest after the edit",
            format!("{} update removes the digest", update.shape_name()),
        )
    })?;
    plan.add(
        image_env,
        &resolved.image,
        after.render_repository_with_tag(),
    )?;
    let digest_scalar = resolved.digest.as_ref().ok_or_else(|| {
        LiveError::new(
            plan.file,
            plan.env_locator,
            "digest variable in split layout",
            "missing",
        )
    })?;
    plan.add(digest_env, digest_scalar, digest.to_string())
}

fn plan_split_repository_tag_digest(
    plan: &mut EnvPlan<'_, '_>,
    repository_env: &str,
    tag_env: &str,
    digest_env: &str,
    resolved: &ResolvedScalars,
    after: &OciReference,
    update: &ImageUpdate,
) -> Result<(), LiveError> {
    let tag = after.tag().ok_or_else(|| {
        LiveError::new(
            plan.file,
            plan.env_locator,
            "repository+tag+digest layout with both tag and digest after the edit",
            format!("{} update removes the tag", update.shape_name()),
        )
    })?;
    let digest = after.digest().ok_or_else(|| {
        LiveError::new(
            plan.file,
            plan.env_locator,
            "repository+tag+digest layout with both tag and digest after the edit",
            format!("{} update removes the digest", update.shape_name()),
        )
    })?;
    let repository_scalar = resolved.repository.as_ref().ok_or_else(|| {
        LiveError::new(
            plan.file,
            plan.env_locator,
            "repository variable in split layout",
            "missing",
        )
    })?;
    plan.add_unchanged(repository_env, repository_scalar);
    let tag_scalar = resolved.tag.as_ref().ok_or_else(|| {
        LiveError::new(
            plan.file,
            plan.env_locator,
            "tag variable in split layout",
            "missing",
        )
    })?;
    plan.add(tag_env, tag_scalar, tag.to_string())?;
    let digest_scalar = resolved.digest.as_ref().ok_or_else(|| {
        LiveError::new(
            plan.file,
            plan.env_locator,
            "digest variable in split layout",
            "missing",
        )
    })?;
    plan.add(digest_env, digest_scalar, digest.to_string())
}

fn scalar_locator(env_locator: &str, var_name: &str) -> String {
    format!("{env_locator}.{var_name}")
}

fn verify_edited(
    file: &str,
    scope: &WorkflowEnvScope,
    edited: &str,
    expected: &[PlannedEnvEdit],
    fallback_locator: &str,
) -> Result<(), LiveError> {
    let document = parse_yaml(file, fallback_locator, edited).map_err(|error| {
        yaml_diagnostic(
            file,
            fallback_locator,
            "post-edit valid workflow YAML",
            error,
        )
    })?;
    let target = locate_env(&document, file, scope).map_err(|error| {
        LiveError::new(
            file,
            fallback_locator,
            "post-edit env mapping at the same scope",
            error.actual,
        )
    })?;
    let env_mapping = expect_mapping(target.node, file, &target.env_locator)?;
    for planned in expected {
        let locator = scalar_locator(&target.env_locator, &planned.var_name);
        let Some(entry) = env_mapping.entry(&planned.var_name) else {
            return Err(LiveError::new(
                file,
                &locator,
                format!("post-edit env var with value {:?}", planned.replacement),
                "missing",
            ));
        };
        let scalar = scalar_from_node(&entry.value, file, &locator)?;
        if scalar.value != planned.replacement {
            return Err(LiveError::new(
                file,
                &locator,
                format!("post-edit env var value {:?}", planned.replacement),
                format!("{:?}", scalar.value),
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{WorkflowEnvLayout, WorkflowEnvScope, WorkflowImageEnvRequest, workflow_image_env};
    use crate::digest::Digest;
    use crate::error::LiveError;
    use crate::oci::{ImageTag, ImageUpdate};

    const DIGEST_OLD: &str =
        "sha256:3dc89fbb70a0e67e9ed566b13812314657dc5721d03d61ea023bb3110f6858cb";
    const DIGEST_NEW: &str =
        "sha256:1111111111111111111111111111111111111111111111111111111111111111";

    fn tag(value: &str) -> ImageTag {
        ImageTag::parse(value).expect("tag")
    }

    fn digest(value: &str) -> Digest {
        Digest::parse(value).expect("digest")
    }

    #[test]
    fn updates_split_job_env_tag_and_digest_preserving_comments() {
        let source = "\
name: Validate Automation

on:
  pull_request:

jobs:
  renovate:
    name: Validate Renovate config
    runs-on: ubuntu-26.04
    timeout-minutes: 10
    env:
      REGISTRY: registry.rwx.im
      REGISTRY_USER: ${{ secrets.REGISTRY_USER }}
      REGISTRY_PASSWORD: ${{ secrets.REGISTRY_PASSWORD }}
      # Pinned to a full version and digest; the regex manager in renovate.json
      # updates both when a new Renovate release is available.
      RENOVATE_IMAGE: ghcr.io/renovatebot/renovate:45.34.1
      RENOVATE_DIGEST: sha256:3dc89fbb70a0e67e9ed566b13812314657dc5721d03d61ea023bb3110f6858cb
    steps:
      - name: Checkout
        uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7.0.1
";
        let expected = source
            .replace("renovate:45.34.1", "renovate:45.35.0")
            .replace(DIGEST_OLD, DIGEST_NEW);
        let request = WorkflowImageEnvRequest {
            file: ".github/workflows/validate-automation.yaml".to_owned(),
            scope: WorkflowEnvScope::Job {
                job: "renovate".to_owned(),
            },
            layout: WorkflowEnvLayout::SplitImageDigest {
                image_env: "RENOVATE_IMAGE".to_owned(),
                digest_env: "RENOVATE_DIGEST".to_owned(),
            },
            update: ImageUpdate::tag_and_digest(tag("45.35.0"), digest(DIGEST_NEW)),
        };
        let outcome = workflow_image_env(source, &request).expect("workflow edit");
        assert_eq!(
            outcome.observed.before.render_full(),
            format!("ghcr.io/renovatebot/renovate:45.34.1@{DIGEST_OLD}")
        );
        assert_eq!(
            outcome.observed.after.render_full(),
            format!("ghcr.io/renovatebot/renovate:45.35.0@{DIGEST_NEW}")
        );
        assert_eq!(outcome.apply().expect("apply"), expected);
        assert_eq!(
            outcome.edits.edits().len(),
            2,
            "both env scalar spans are staged atomically"
        );
    }

    #[test]
    fn updates_workflow_single_env_and_preserves_quotes_and_comments() {
        let source = "\
name: Workflow
env:
  # keep this comment
  IMAGE: \"ghcr.io/mkroman/neuradex:ci\" # pinned here
  OTHER: unchanged
jobs:
  build:
    runs-on: ubuntu-latest
    steps:
      - run: echo ok
";
        let expected = source.replace(
            "ghcr.io/mkroman/neuradex:ci",
            &format!("ghcr.io/mkroman/neuradex:1.2.3@{DIGEST_NEW}"),
        );
        let request = WorkflowImageEnvRequest {
            file: ".github/workflows/deployment-test.yaml".to_owned(),
            scope: WorkflowEnvScope::Workflow,
            layout: WorkflowEnvLayout::Single {
                image_env: "IMAGE".to_owned(),
            },
            update: ImageUpdate::tag_and_digest(tag("1.2.3"), digest(DIGEST_NEW)),
        };
        let outcome = workflow_image_env(source, &request).expect("workflow edit");
        assert_eq!(outcome.apply().expect("apply"), expected);
        assert_eq!(
            outcome.observed.before.render_full(),
            "ghcr.io/mkroman/neuradex:ci"
        );
    }

    #[test]
    fn updates_step_env_with_unique_step_id() {
        let source = "\
jobs:
  kind:
    steps:
      - name: Check out
        uses: actions/checkout@v7
      - name: Run smoke checks
        id: smoke
        env:
          # keep me
          CURL_IMAGE: 'curlimages/curl:8.23.0' # old
          OTHER: value
        run: echo ok
  other:
    steps:
      - name: Unrelated
        id: other-step
        env:
          CURL_IMAGE: curlimages/curl:8.1.0
";
        let expected = source.replace("curlimages/curl:8.23.0", "curlimages/curl:8.24.0");
        let request = WorkflowImageEnvRequest {
            file: ".github/workflows/deployment-test.yaml".to_owned(),
            scope: WorkflowEnvScope::Step {
                job: "kind".to_owned(),
                step: "smoke".to_owned(),
            },
            layout: WorkflowEnvLayout::Single {
                image_env: "CURL_IMAGE".to_owned(),
            },
            update: ImageUpdate::tag_only(tag("8.24.0")),
        };
        let outcome = workflow_image_env(source, &request).expect("step edit");
        assert_eq!(outcome.apply().expect("apply"), expected);
        assert_eq!(outcome.observed.scope_locator, "jobs.kind.steps[1]");
    }

    #[test]
    fn resolves_step_by_name_and_scopes_duplicate_ids_to_the_given_job() {
        let source = "\
jobs:
  kind:
    steps:
      - name: Checkout
        uses: actions/checkout@v7
      - name: Run smoke checks
        id: smoke
        env:
          CURL_IMAGE: curlimages/curl:8.23.0
        run: echo ok
  other:
    steps:
      - name: Unrelated
        id: smoke
        env:
          CURL_IMAGE: curlimages/curl:8.1.0
      - name: Dynamic ${{ matrix.name }}
        run: echo ${{ matrix.name }}
";
        let expected = source.replace("curlimages/curl:8.23.0", "curlimages/curl:8.24.0");
        let by_name = WorkflowImageEnvRequest {
            file: ".github/workflows/deployment-test.yaml".to_owned(),
            scope: WorkflowEnvScope::Step {
                job: "kind".to_owned(),
                step: "Run smoke checks".to_owned(),
            },
            layout: WorkflowEnvLayout::Single {
                image_env: "CURL_IMAGE".to_owned(),
            },
            update: ImageUpdate::tag_only(tag("8.24.0")),
        };
        let outcome = workflow_image_env(source, &by_name).expect("step by name");
        assert_eq!(outcome.apply().expect("apply"), expected);
        assert_eq!(outcome.observed.scope_locator, "jobs.kind.steps[1]");

        let by_id = WorkflowImageEnvRequest {
            scope: WorkflowEnvScope::Step {
                job: "other".to_owned(),
                step: "smoke".to_owned(),
            },
            layout: WorkflowEnvLayout::Single {
                image_env: "CURL_IMAGE".to_owned(),
            },
            update: ImageUpdate::tag_only(tag("8.2.0")),
            ..by_name
        };
        let outcome = workflow_image_env(source, &by_id).expect("duplicate id scoped by job");
        assert_eq!(
            outcome.apply().expect("apply"),
            source.replace("curlimages/curl:8.1.0", "curlimages/curl:8.2.0")
        );
        assert_eq!(outcome.observed.scope_locator, "jobs.other.steps[0]");
    }

    #[test]
    fn updates_repository_tag_digest_layout_preserving_registry_spelling() {
        let source = "\
env:
  IMAGE_REPOSITORY: mirror.gcr.io/library/busybox
  IMAGE_TAG: '1.37.0' # tag comment
  IMAGE_DIGEST: \"sha256:66a6306db78bf2dbf3487f293aa8d6990d8e506fdffab9cc43fe422becf886e4\"
";
        let expected = source.replace("'1.37.0'", "'1.38.0'").replace(
            "sha256:66a6306db78bf2dbf3487f293aa8d6990d8e506fdffab9cc43fe422becf886e4",
            DIGEST_NEW,
        );
        let request = WorkflowImageEnvRequest {
            file: ".github/workflows/image.yaml".to_owned(),
            scope: WorkflowEnvScope::Workflow,
            layout: WorkflowEnvLayout::SplitRepositoryTagDigest {
                repository_env: "IMAGE_REPOSITORY".to_owned(),
                tag_env: "IMAGE_TAG".to_owned(),
                digest_env: "IMAGE_DIGEST".to_owned(),
            },
            update: ImageUpdate::tag_and_digest(tag("1.38.0"), digest(DIGEST_NEW)),
        };
        let outcome = workflow_image_env(source, &request).expect("layout edit");
        assert_eq!(outcome.apply().expect("apply"), expected);
        assert_eq!(
            outcome.observed.before.render_repository(),
            "mirror.gcr.io/library/busybox"
        );
    }

    #[test]
    fn preserves_crlf_and_final_newline_in_env_scalar() {
        let source = "env:\r\n  IMAGE: ghcr.io/org/app:1.0.0 # keep\r\n  OTHER: x\r\n";
        let expected = "env:\r\n  IMAGE: ghcr.io/org/app:1.1.0 # keep\r\n  OTHER: x\r\n";
        let request = WorkflowImageEnvRequest {
            file: ".github/workflows/ci.yaml".to_owned(),
            scope: WorkflowEnvScope::Workflow,
            layout: WorkflowEnvLayout::Single {
                image_env: "IMAGE".to_owned(),
            },
            update: ImageUpdate::tag_only(tag("1.1.0")),
        };
        let outcome = workflow_image_env(source, &request).expect("crlf edit");
        assert_eq!(outcome.apply().expect("apply"), expected);
    }

    fn base_request(scope: WorkflowEnvScope, layout: WorkflowEnvLayout) -> WorkflowImageEnvRequest {
        WorkflowImageEnvRequest {
            file: ".github/workflows/ci.yaml".to_owned(),
            scope,
            layout,
            update: ImageUpdate::tag_only(tag("2.0.0")),
        }
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn rejects_shadowing_ambiguous_expressions_and_bad_shapes() {
        let shadowing = "\
env:
  IMAGE: ghcr.io/org/app:1.0.0
jobs:
  build:
    env:
      IMAGE: ghcr.io/org/app:1.0.0
    steps:
      - run: echo hi
";
        let error = workflow_image_env(
            shadowing,
            &base_request(
                WorkflowEnvScope::Workflow,
                WorkflowEnvLayout::Single {
                    image_env: "IMAGE".to_owned(),
                },
            ),
        )
        .expect_err("shadowing workflow env rejected");
        assert_eq!(error.locator, "jobs.build.env.IMAGE");

        let job_shadowing = "\
jobs:
  build:
    env:
      IMAGE: ghcr.io/org/app:1.0.0
    steps:
      - env:
          IMAGE: ghcr.io/org/app:1.0.0
        run: echo hi
";
        let error = workflow_image_env(
            job_shadowing,
            &base_request(
                WorkflowEnvScope::Job {
                    job: "build".to_owned(),
                },
                WorkflowEnvLayout::Single {
                    image_env: "IMAGE".to_owned(),
                },
            ),
        )
        .expect_err("shadowing job env rejected");
        assert_eq!(error.locator, "jobs.build.steps[0].env.IMAGE");

        let duplicate_ids_in_job = "\
jobs:
  a:
    steps:
      - id: same
        env:
          IMAGE: ghcr.io/org/app:1.0.0
      - name: same
        env:
          IMAGE: ghcr.io/org/app:1.0.0
";
        let error = workflow_image_env(
            duplicate_ids_in_job,
            &base_request(
                WorkflowEnvScope::Step {
                    job: "a".to_owned(),
                    step: "same".to_owned(),
                },
                WorkflowEnvLayout::Single {
                    image_env: "IMAGE".to_owned(),
                },
            ),
        )
        .expect_err("ambiguous step id and name rejected");
        assert!(error.actual.contains("2 matching steps"));

        let missing_job = "jobs:\n  a:\n    steps:\n      - name: build\n        env:\n          IMAGE: ghcr.io/org/app:1.0.0\n";
        let error = workflow_image_env(
            missing_job,
            &base_request(
                WorkflowEnvScope::Step {
                    job: "missing".to_owned(),
                    step: "build".to_owned(),
                },
                WorkflowEnvLayout::Single {
                    image_env: "IMAGE".to_owned(),
                },
            ),
        )
        .expect_err("missing job rejected");
        assert!(error.expected.contains("mapping key \"missing\""));

        let missing = "jobs:\n  a:\n    steps:\n      - id: other\n        env:\n          IMAGE: ghcr.io/org/app:1.0.0\n";
        assert!(
            workflow_image_env(
                missing,
                &base_request(
                    WorkflowEnvScope::Step {
                        job: "a".to_owned(),
                        step: "missing".to_owned(),
                    },
                    WorkflowEnvLayout::Single {
                        image_env: "IMAGE".to_owned(),
                    },
                ),
            )
            .is_err()
        );

        let expression = "env:\n  IMAGE: ghcr.io/org/app:${{ github.sha }}\n";
        let error = workflow_image_env(
            expression,
            &base_request(
                WorkflowEnvScope::Workflow,
                WorkflowEnvLayout::Single {
                    image_env: "IMAGE".to_owned(),
                },
            ),
        )
        .expect_err("expression rejected");
        assert!(error.actual.contains("expression"));

        let non_scalar = "env:\n  IMAGE:\n    - ghcr.io/org/app:1.0.0\n";
        let error = workflow_image_env(
            non_scalar,
            &base_request(
                WorkflowEnvScope::Workflow,
                WorkflowEnvLayout::Single {
                    image_env: "IMAGE".to_owned(),
                },
            ),
        )
        .expect_err("non scalar rejected");
        assert!(error.actual.contains("sequence"));

        let merge = "\
base: &base
  IMAGE: ghcr.io/org/app:1.0.0
env:
  <<: *base
";
        let error = workflow_image_env(
            merge,
            &base_request(
                WorkflowEnvScope::Workflow,
                WorkflowEnvLayout::Single {
                    image_env: "IMAGE".to_owned(),
                },
            ),
        )
        .expect_err("merge mapping rejected");
        assert!(error.actual.contains("merge key"), "{error}");

        let split =
            format!("env:\n  IMAGE: ghcr.io/org/app:1.0.0@{DIGEST_OLD}\n  DIGEST: {DIGEST_NEW}\n");
        let error = workflow_image_env(
            &split,
            &base_request(
                WorkflowEnvScope::Workflow,
                WorkflowEnvLayout::SplitImageDigest {
                    image_env: "IMAGE".to_owned(),
                    digest_env: "DIGEST".to_owned(),
                },
            ),
        )
        .expect_err("embedded digest in split image env rejected");
        assert!(error.expected.contains("without an embedded digest"));

        let missing_digest = "env:\n  IMAGE: ghcr.io/org/app:1.0.0\n  DIGEST: not-a-digest\n";
        let error = workflow_image_env(
            missing_digest,
            &base_request(
                WorkflowEnvScope::Workflow,
                WorkflowEnvLayout::SplitImageDigest {
                    image_env: "IMAGE".to_owned(),
                    digest_env: "DIGEST".to_owned(),
                },
            ),
        )
        .expect_err("invalid digest rejected");
        assert!(error.expected.contains("sha256"));
    }

    #[test]
    fn rejects_invalid_layout_env_names() {
        let source = "env:\n  IMAGE: ghcr.io/org/app:1.0.0\n";
        for name in ["", "1IMAGE", "CURL-IMAGE", "BAD IMAGE", "IMAGE\n"] {
            let error = workflow_image_env(
                source,
                &base_request(
                    WorkflowEnvScope::Workflow,
                    WorkflowEnvLayout::Single {
                        image_env: name.to_owned(),
                    },
                ),
            )
            .expect_err("invalid env name rejected");
            assert_eq!(error.file, ".github/workflows/ci.yaml");
            assert_eq!(error.locator, "env");
            assert!(error.expected.contains("[A-Za-z_][A-Za-z0-9_]*"), "{error}");
            assert!(error.actual.contains("invalid env var name"), "{error}");
        }
    }

    #[test]
    fn diagnostics_carry_file_locator_expected_and_actual() {
        let source = "env:\n  OTHER: value\n";
        let error: LiveError = workflow_image_env(
            source,
            &base_request(
                WorkflowEnvScope::Workflow,
                WorkflowEnvLayout::Single {
                    image_env: "IMAGE".to_owned(),
                },
            ),
        )
        .expect_err("missing env var");
        assert_eq!(error.file, ".github/workflows/ci.yaml");
        assert_eq!(error.locator, "env.IMAGE");
        assert!(error.expected.contains("IMAGE"));
        assert_eq!(error.actual, "missing");
    }
}
