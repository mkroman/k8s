//! Canonical labels for occurrence locators.

use revendor_core::{OccurrenceLocator, WorkflowEnvLayout, WorkflowScope};

use crate::yaml::YamlPath;

pub(crate) fn locator_label(locator: &OccurrenceLocator) -> String {
    match locator {
        OccurrenceLocator::YamlScalar { path } => {
            format!("yaml-scalar {}", path_label(path))
        }
        OccurrenceLocator::ArtifactHubImage { path, entry } => {
            format!("artifact-hub-image {} entry {entry:?}", path_label(path))
        }
        OccurrenceLocator::WorkflowEnv { scope, layout } => {
            format!(
                "workflow-env {} {}",
                workflow_scope_label(scope),
                workflow_layout_label(layout)
            )
        }
        OccurrenceLocator::ImageRefFile {} => "image-ref-file".to_owned(),
    }
}

fn path_label(path: &[String]) -> String {
    YamlPath::new(path.iter().cloned()).to_string()
}

fn workflow_scope_label(scope: &WorkflowScope) -> String {
    match scope {
        WorkflowScope::Workflow {} => "workflow".to_owned(),
        WorkflowScope::Job { job } => format!("job.{job}"),
        WorkflowScope::Step { job, step } => format!("job.{job}.step[{step:?}]"),
    }
}

fn workflow_layout_label(layout: &WorkflowEnvLayout) -> String {
    match layout {
        WorkflowEnvLayout::Inline { env } => format!("inline({env})"),
        WorkflowEnvLayout::SplitImageDigest {
            image_env,
            digest_env,
        } => format!("split-image-digest({image_env},{digest_env})"),
        WorkflowEnvLayout::SplitRepositoryTagDigest {
            repository_env,
            tag_env,
            digest_env,
        } => format!("split-repository-tag-digest({repository_env},{tag_env},{digest_env})"),
    }
}
