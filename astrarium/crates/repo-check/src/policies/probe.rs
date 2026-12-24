//! Probe contract policy for opted-in catalogue applications.
//!
//! `probe: true` in chart-local e2e metadata opts an Application into the
//! shared probe checks. Its `kind` profile must render at least one probe Job;
//! every probe Job in any profile must carry the discovery labels, a positive
//! `activeDeadlineSeconds`, no `spec.selector`, renderer-specific hook
//! annotations, and the restricted pod/container security context with an
//! explicit `automountServiceAccountToken` key. Probe-related RBAC and
//! `ServiceAccounts` must render as normal resources rather than hooks.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;

use super::policy_finding;
use crate::render::Profile;
use crate::report::Finding;

const PROBE_COMPONENT_LABEL: &str = "app.kubernetes.io/component";
const PROBE_COMPONENT_VALUE: &str = "e2e-probe";
const PROBE_APP_LABEL: &str = "e2e.uplink.io/app";

/// Catalogue entry information needed by the probe policy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ProbeEntry {
    /// The Application name.
    pub(crate) name: String,
    /// Whether the source is a Helm chart (otherwise Kustomize).
    pub(crate) helm: bool,
    /// Whether chart-local metadata explicitly opts into probes.
    pub(crate) probe: bool,
}

/// Parsed documents for one rendered profile of an application.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ProfileDocs<'a> {
    /// The rendering profile.
    pub(crate) profile: Profile,
    /// Parsed Kubernetes documents.
    pub(crate) docs: &'a [Value],
}

/// Evaluates the probe contract for the selected catalogue entries.
pub(crate) fn evaluate_probe_contract(
    entries: &[ProbeEntry],
    profiles_by_app: &BTreeMap<String, Vec<ProfileDocs<'_>>>,
    checks: &mut usize,
    findings: &mut Vec<Finding>,
) {
    for entry in entries {
        let profiles = profiles_by_app.get(&entry.name);
        let mut kind_probe_jobs = 0_usize;
        let mut probe_jobs: Vec<(Profile, &Value)> = Vec::new();
        let mut probe_service_accounts = BTreeSet::new();
        if let Some(profiles) = profiles {
            for profile_docs in profiles {
                for document in profile_docs.docs {
                    if !is_probe_job(document) {
                        continue;
                    }
                    if profile_docs.profile == Profile::Kind {
                        kind_probe_jobs += 1;
                    }
                    if let Some(service_account) = document
                        .pointer("/spec/template/spec/serviceAccountName")
                        .and_then(Value::as_str)
                        .filter(|name| !name.is_empty())
                    {
                        probe_service_accounts.insert(service_account.to_owned());
                    }
                    probe_jobs.push((profile_docs.profile, document));
                }
            }
        }
        if entry.probe {
            *checks += 1;
            if kind_probe_jobs == 0 {
                findings.push(policy_finding(
                    "probe-scope",
                    format!("app {} (kind)", entry.name),
                    format!(
                        "app {} opts into probe: true but its kind profile renders no Job labeled {PROBE_COMPONENT_LABEL}={PROBE_COMPONENT_VALUE}",
                        entry.name
                    ),
                ));
            }
        }
        for (profile, job) in &probe_jobs {
            *checks += 1;
            validate_probe_job(&entry.name, entry.helm, *profile, job, findings);
        }
        if let Some(profiles) = profiles {
            let marked = collect_probe_rbac(&entry.name, profiles, &probe_service_accounts);
            if !marked.is_empty() {
                for profile_docs in profiles {
                    for document in profile_docs.docs {
                        if !is_rbac_candidate(document) {
                            continue;
                        }
                        let Some(identity) = resource_identity(document) else {
                            continue;
                        };
                        if !marked.contains(&identity) {
                            continue;
                        }
                        *checks += 1;
                        let hook_annotations = hook_annotations(document);
                        if hook_annotations.is_empty() {
                            continue;
                        }
                        let kind = document
                            .get("kind")
                            .and_then(Value::as_str)
                            .unwrap_or("resource");
                        let name = document
                            .pointer("/metadata/name")
                            .and_then(Value::as_str)
                            .unwrap_or("<unnamed>");
                        findings.push(policy_finding(
                            "probe-rbac-hook",
                            format!(
                                "app {} ({})",
                                entry.name,
                                profile_docs.profile.as_str()
                            ),
                            format!(
                                "{kind}/{name}: probe-related RBAC/ServiceAccount must render as normal resources, never hooks (found {})",
                                hook_annotations.join(", ")
                            ),
                        ));
                    }
                }
            }
        }
    }
}

fn is_probe_job(document: &Value) -> bool {
    document.get("kind").and_then(Value::as_str) == Some("Job")
        && document
            .pointer("/metadata/labels")
            .and_then(Value::as_object)
            .and_then(|labels| labels.get(PROBE_COMPONENT_LABEL))
            .and_then(Value::as_str)
            == Some(PROBE_COMPONENT_VALUE)
}

fn validate_probe_job(
    app: &str,
    helm: bool,
    profile: Profile,
    job: &Value,
    findings: &mut Vec<Finding>,
) {
    let name = job
        .pointer("/metadata/name")
        .and_then(Value::as_str)
        .unwrap_or("<unnamed>");
    let subject = format!("app {app} ({})", profile.as_str());
    let labels = job.pointer("/metadata/labels").and_then(Value::as_object);
    let app_label = labels
        .and_then(|labels| labels.get(PROBE_APP_LABEL))
        .and_then(Value::as_str);
    if app_label != Some(app) {
        findings.push(policy_finding(
            "probe-job-label",
            subject.clone(),
            format!(
                "Job/{name}: metadata.labels[{PROBE_APP_LABEL:?}] must be {app:?} (found {app_label:?})"
            ),
        ));
    }
    let deadline = job
        .pointer("/spec/activeDeadlineSeconds")
        .and_then(Value::as_i64);
    if deadline.is_none_or(|seconds| seconds <= 0) {
        findings.push(policy_finding(
            "probe-job-deadline",
            subject.clone(),
            format!("Job/{name}: spec.activeDeadlineSeconds must be greater than 0"),
        ));
    }
    if job
        .pointer("/spec")
        .and_then(Value::as_object)
        .is_some_and(|spec| spec.contains_key("selector"))
    {
        findings.push(policy_finding(
            "probe-job-selector",
            subject,
            format!("Job/{name}: spec.selector must be absent so the Job controller generates it"),
        ));
    }
    let annotations = job
        .pointer("/metadata/annotations")
        .and_then(Value::as_object);
    validate_probe_hooks(app, helm, profile, name, annotations, findings);
    validate_probe_security(app, profile, name, job, findings);
}

fn validate_probe_hooks(
    app: &str,
    helm: bool,
    profile: Profile,
    job_name: &str,
    annotations: Option<&serde_json::Map<String, Value>>,
    findings: &mut Vec<Finding>,
) {
    let required: [(&str, &[&str]); 2] = if helm {
        [
            ("helm.sh/hook", &["post-install", "post-upgrade"]),
            (
                "helm.sh/hook-delete-policy",
                &["before-hook-creation", "hook-succeeded"],
            ),
        ]
    } else {
        [
            ("argocd.argoproj.io/hook", &["PostSync"]),
            (
                "argocd.argoproj.io/hook-delete-policy",
                &["BeforeHookCreation", "HookSucceeded"],
            ),
        ]
    };
    let mut issues = Vec::new();
    for (key, expected) in required {
        let expected_set: BTreeSet<String> =
            expected.iter().map(|value| (*value).to_owned()).collect();
        let actual = annotation_tokens(annotations.and_then(|values| values.get(key)));
        if actual.as_ref() != Some(&expected_set) {
            issues.push(format!(
                "{key} must be {:?} (found {})",
                expected.join(","),
                annotations
                    .and_then(|values| values.get(key))
                    .and_then(Value::as_str)
                    .map_or_else(|| "<missing>".to_owned(), |value| format!("{value:?}"))
            ));
        }
    }
    if !issues.is_empty() {
        let renderer = if helm { "Helm" } else { "Kustomize" };
        findings.push(policy_finding(
            "probe-job-hooks",
            format!("app {app} ({})", profile.as_str()),
            format!("Job/{job_name} ({renderer} hooks): {}", issues.join("; ")),
        ));
    }
}

fn annotation_tokens(value: Option<&Value>) -> Option<BTreeSet<String>> {
    value.and_then(Value::as_str).map(|value| {
        value
            .split(',')
            .map(str::trim)
            .filter(|token| !token.is_empty())
            .map(str::to_owned)
            .collect()
    })
}

fn validate_probe_security(
    app: &str,
    profile: Profile,
    job_name: &str,
    job: &Value,
    findings: &mut Vec<Finding>,
) {
    let subject = format!("app {app} ({})", profile.as_str());
    let pod_spec = job
        .pointer("/spec/template/spec")
        .and_then(Value::as_object);
    let automount_valid = pod_spec
        .and_then(|spec| spec.get("automountServiceAccountToken"))
        .is_some_and(Value::is_boolean);
    if !automount_valid {
        findings.push(policy_finding(
            "probe-automount-token",
            subject.clone(),
            format!(
                "Job/{job_name}: spec.template.spec must carry an explicit boolean automountServiceAccountToken key"
            ),
        ));
    }
    let Some(pod_spec) = pod_spec else {
        findings.push(policy_finding(
            "probe-security-context",
            subject,
            format!("Job/{job_name}: spec.template.spec is missing"),
        ));
        return;
    };
    let pod_security_context = pod_spec.get("securityContext").and_then(Value::as_object);
    let mut violations = Vec::new();
    match pod_spec.get("containers").and_then(Value::as_array) {
        Some(containers) if !containers.is_empty() => {
            for (index, container) in containers.iter().enumerate() {
                validate_container(
                    "containers",
                    index,
                    container,
                    pod_security_context,
                    &mut violations,
                );
            }
        }
        _ => violations
            .push("spec.template.spec.containers must contain at least one container".to_owned()),
    }
    if let Some(init_containers) = pod_spec.get("initContainers") {
        match init_containers.as_array() {
            Some(entries) => {
                for (index, container) in entries.iter().enumerate() {
                    validate_container(
                        "initContainers",
                        index,
                        container,
                        pod_security_context,
                        &mut violations,
                    );
                }
            }
            None => {
                violations.push("spec.template.spec.initContainers must be an array".to_owned());
            }
        }
    }
    if !violations.is_empty() {
        findings.push(policy_finding(
            "probe-security-context",
            subject,
            format!(
                "Job/{job_name}: restricted security context violations: {}",
                violations.join("; ")
            ),
        ));
    }
}

fn validate_container(
    field: &str,
    index: usize,
    container: &Value,
    pod_security_context: Option<&serde_json::Map<String, Value>>,
    violations: &mut Vec<String>,
) {
    let Some(container_object) = container.as_object() else {
        violations.push(format!("{field}[{index}] must be an object"));
        return;
    };
    let name = container_object
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("<unnamed>");
    let label = format!("{field}[{index}] {name:?}");
    let container_security_context = container_object
        .get("securityContext")
        .and_then(Value::as_object);
    if inherited_bool(
        container_security_context,
        pod_security_context,
        "runAsNonRoot",
    ) != Some(true)
    {
        violations.push(format!(
            "{label}: runAsNonRoot must be true (on the pod or container)"
        ));
    }
    if container_security_context
        .and_then(|security| security.get("allowPrivilegeEscalation"))
        .and_then(Value::as_bool)
        != Some(false)
    {
        violations.push(format!(
            "{label}: securityContext.allowPrivilegeEscalation must be false"
        ));
    }
    if container_security_context
        .and_then(|security| security.get("readOnlyRootFilesystem"))
        .and_then(Value::as_bool)
        != Some(true)
    {
        violations.push(format!(
            "{label}: securityContext.readOnlyRootFilesystem must be true"
        ));
    }
    let drops_all = container_security_context
        .and_then(|security| security.get("capabilities"))
        .and_then(Value::as_object)
        .and_then(|capabilities| capabilities.get("drop"))
        .and_then(Value::as_array)
        .is_some_and(|drops| drops.iter().any(|drop| drop.as_str() == Some("ALL")));
    if !drops_all {
        violations.push(format!(
            "{label}: securityContext.capabilities.drop must include \"ALL\""
        ));
    }
    if effective_seccomp(container_security_context, pod_security_context) != Some("RuntimeDefault")
    {
        violations.push(format!(
            "{label}: seccompProfile.type must be RuntimeDefault (on the pod or container)"
        ));
    }
}

fn inherited_bool(
    container_security_context: Option<&serde_json::Map<String, Value>>,
    pod_security_context: Option<&serde_json::Map<String, Value>>,
    key: &str,
) -> Option<bool> {
    if let Some(value) = container_security_context.and_then(|security| security.get(key)) {
        return value.as_bool();
    }
    pod_security_context
        .and_then(|security| security.get(key))
        .and_then(Value::as_bool)
}

fn effective_seccomp(
    container_security_context: Option<&serde_json::Map<String, Value>>,
    pod_security_context: Option<&serde_json::Map<String, Value>>,
) -> Option<&'static str> {
    let source = if let Some(profile) =
        container_security_context.and_then(|security| security.get("seccompProfile"))
    {
        profile
    } else {
        pod_security_context.and_then(|security| security.get("seccompProfile"))?
    };
    match source.get("type").and_then(Value::as_str) {
        Some("RuntimeDefault") => Some("RuntimeDefault"),
        _ => None,
    }
}

fn is_rbac_candidate(document: &Value) -> bool {
    matches!(
        document.get("kind").and_then(Value::as_str),
        Some("ServiceAccount" | "Role" | "RoleBinding" | "ClusterRole" | "ClusterRoleBinding")
    )
}

fn resource_identity(document: &Value) -> Option<String> {
    let kind = document.get("kind").and_then(Value::as_str)?;
    let name = document.pointer("/metadata/name").and_then(Value::as_str)?;
    let namespace = document
        .pointer("/metadata/namespace")
        .and_then(Value::as_str)
        .unwrap_or_default();
    Some(format!("{kind}|{namespace}|{name}"))
}

fn collect_probe_rbac(
    app: &str,
    profiles: &[ProfileDocs<'_>],
    probe_service_accounts: &BTreeSet<String>,
) -> BTreeSet<String> {
    let candidates: Vec<&Value> = profiles
        .iter()
        .flat_map(|profile| profile.docs.iter())
        .filter(|document| is_rbac_candidate(document))
        .collect();
    let mut marked = BTreeSet::new();
    for document in &candidates {
        let identity = resource_identity(document);
        let labels_match = document
            .pointer("/metadata/labels")
            .and_then(Value::as_object)
            .is_some_and(|labels| {
                labels.get(PROBE_COMPONENT_LABEL).and_then(Value::as_str)
                    == Some(PROBE_COMPONENT_VALUE)
                    || labels.get(PROBE_APP_LABEL).and_then(Value::as_str) == Some(app)
            });
        let service_account_match = document.get("kind").and_then(Value::as_str)
            == Some("ServiceAccount")
            && document
                .pointer("/metadata/name")
                .and_then(Value::as_str)
                .is_some_and(|name| probe_service_accounts.contains(name));
        let subject_match = matches!(
            document.get("kind").and_then(Value::as_str),
            Some("RoleBinding" | "ClusterRoleBinding")
        ) && document
            .get("subjects")
            .and_then(Value::as_array)
            .is_some_and(|subjects| {
                subjects.iter().any(|subject| {
                    subject.get("kind").and_then(Value::as_str) == Some("ServiceAccount")
                        && subject
                            .get("name")
                            .and_then(Value::as_str)
                            .is_some_and(|name| probe_service_accounts.contains(name))
                })
            });
        if (labels_match || service_account_match || subject_match)
            && let Some(identity) = identity
        {
            marked.insert(identity);
        }
    }
    loop {
        let mut changed = false;
        for document in &candidates {
            if !matches!(
                document.get("kind").and_then(Value::as_str),
                Some("RoleBinding" | "ClusterRoleBinding")
            ) {
                continue;
            }
            let Some(identity) = resource_identity(document) else {
                continue;
            };
            if !marked.contains(&identity) {
                continue;
            }
            let Some(role_ref) = document.get("roleRef").and_then(Value::as_object) else {
                continue;
            };
            let role_kind = role_ref.get("kind").and_then(Value::as_str);
            let role_name = role_ref.get("name").and_then(Value::as_str);
            let binding_namespace = document
                .pointer("/metadata/namespace")
                .and_then(Value::as_str)
                .unwrap_or_default();
            for role in &candidates {
                if role.get("kind").and_then(Value::as_str) != role_kind {
                    continue;
                }
                if role.pointer("/metadata/name").and_then(Value::as_str) != role_name {
                    continue;
                }
                let role_namespace = role
                    .pointer("/metadata/namespace")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if role_kind == Some("Role")
                    && !binding_namespace.is_empty()
                    && !role_namespace.is_empty()
                    && binding_namespace != role_namespace
                {
                    continue;
                }
                if let Some(role_identity) = resource_identity(role)
                    && marked.insert(role_identity)
                {
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }
    marked
}

fn hook_annotations(document: &Value) -> Vec<String> {
    let Some(annotations) = document
        .pointer("/metadata/annotations")
        .and_then(Value::as_object)
    else {
        return Vec::new();
    };
    ["helm.sh/hook", "argocd.argoproj.io/hook"]
        .into_iter()
        .filter_map(|key| {
            annotations.get(key).map(|value| {
                format!(
                    "{key}={}",
                    value
                        .as_str()
                        .map_or_else(|| value.to_string(), str::to_owned)
                )
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use serde_json::{Value, json};

    use super::{ProbeEntry, ProfileDocs, evaluate_probe_contract};
    use crate::render::Profile;
    use crate::report::Finding;

    fn valid_helm_job() -> Value {
        json!({
            "apiVersion": "batch/v1",
            "kind": "Job",
            "metadata": {
                "name": "probe",
                "labels": {
                    "app.kubernetes.io/component": "e2e-probe",
                    "e2e.uplink.io/app": "demo"
                },
                "annotations": {
                    "helm.sh/hook": "post-install,post-upgrade",
                    "helm.sh/hook-delete-policy": "before-hook-creation,hook-succeeded"
                }
            },
            "spec": {
                "activeDeadlineSeconds": 120,
                "template": {
                    "spec": {
                        "automountServiceAccountToken": false,
                        "securityContext": {
                            "runAsNonRoot": true,
                            "seccompProfile": {"type": "RuntimeDefault"}
                        },
                        "initContainers": [{
                            "name": "init",
                            "securityContext": {
                                "allowPrivilegeEscalation": false,
                                "readOnlyRootFilesystem": true,
                                "capabilities": {"drop": ["ALL"]}
                            }
                        }],
                        "containers": [{
                            "name": "probe",
                            "securityContext": {
                                "allowPrivilegeEscalation": false,
                                "readOnlyRootFilesystem": true,
                                "capabilities": {"drop": ["ALL"]}
                            }
                        }]
                    }
                }
            }
        })
    }

    fn valid_kustomize_job() -> Value {
        let mut job = valid_helm_job();
        let annotations = job
            .pointer_mut("/metadata/annotations")
            .and_then(Value::as_object_mut)
            .expect("annotations");
        annotations.remove("helm.sh/hook");
        annotations.remove("helm.sh/hook-delete-policy");
        annotations.insert("argocd.argoproj.io/hook".to_owned(), json!("PostSync"));
        annotations.insert(
            "argocd.argoproj.io/hook-delete-policy".to_owned(),
            json!("BeforeHookCreation,HookSucceeded"),
        );
        job
    }

    fn evaluate(entry: ProbeEntry, profiles: &[(Profile, Vec<Value>)]) -> (usize, Vec<Finding>) {
        let profile_docs: Vec<ProfileDocs<'_>> = profiles
            .iter()
            .map(|(profile, docs)| ProfileDocs {
                profile: *profile,
                docs: docs.as_slice(),
            })
            .collect();
        let mut by_app = BTreeMap::new();
        by_app.insert(entry.name.clone(), profile_docs);
        let mut checks = 0;
        let mut findings = Vec::new();
        evaluate_probe_contract(&[entry], &by_app, &mut checks, &mut findings);
        (checks, findings)
    }

    fn entry(name: &str, helm: bool, probe: bool) -> ProbeEntry {
        ProbeEntry {
            name: name.to_owned(),
            helm,
            probe,
        }
    }

    #[test]
    fn accepts_valid_helm_and_kustomize_probe_jobs() {
        let (checks, findings) = evaluate(
            entry("demo", true, true),
            &[
                (Profile::Kind, vec![valid_helm_job()]),
                (Profile::Prod, Vec::new()),
            ],
        );
        assert!(findings.is_empty(), "{findings:?}");
        assert_eq!(checks, 2);

        let (_, findings) = evaluate(
            entry("demo", false, true),
            &[(Profile::Kind, vec![valid_kustomize_job()])],
        );
        assert!(findings.is_empty(), "{findings:?}");
    }

    #[test]
    fn probe_scope_requires_a_kind_probe_job_but_allows_empty_prod() {
        let (_, findings) = evaluate(
            entry("demo", true, true),
            &[
                (Profile::Kind, vec![valid_helm_job()]),
                (Profile::Prod, Vec::new()),
            ],
        );
        assert_eq!(findings.len(), 0);
        let (_, findings) = evaluate(
            entry("demo", true, true),
            &[(
                Profile::Kind,
                vec![
                    json!({"apiVersion": "batch/v1", "kind": "Job", "metadata": {"name": "regular"}}),
                ],
            )],
        );
        assert_eq!(findings.len(), 1);
        assert!(findings[0].message.contains("[probe-scope]"));
        assert_eq!(findings[0].subject.as_deref(), Some("app demo (kind)"));

        // Non-opted-in entries are not required to render probe Jobs even if
        // unrelated Jobs exist.
        let (checks, findings) = evaluate(
            entry("aggregator", true, false),
            &[(
                Profile::Kind,
                vec![
                    json!({"apiVersion": "batch/v1", "kind": "Job", "metadata": {"name": "regular"}}),
                ],
            )],
        );
        assert!(findings.is_empty(), "{findings:?}");
        assert_eq!(checks, 0);
    }

    #[test]
    fn rejects_bad_probe_job_labels_deadline_and_selector() {
        let mut job = valid_helm_job();
        job["metadata"]["labels"]["e2e.uplink.io/app"] = json!("wrong-app");
        job["spec"]["activeDeadlineSeconds"] = json!(0);
        job["spec"]["selector"] = json!({"matchLabels": {"a": "b"}});
        let (_, findings) = evaluate(entry("demo", true, true), &[(Profile::Kind, vec![job])]);
        let messages: Vec<&str> = findings
            .iter()
            .map(|finding| finding.message.as_str())
            .collect();
        assert!(
            messages
                .iter()
                .any(|message| message.contains("[probe-job-label]"))
        );
        assert!(
            messages
                .iter()
                .any(|message| message.contains("[probe-job-deadline]"))
        );
        assert!(
            messages
                .iter()
                .any(|message| message.contains("[probe-job-selector]"))
        );
        assert!(
            findings
                .iter()
                .all(|finding| finding.subject.as_deref() == Some("app demo (kind)"))
        );
    }

    #[test]
    fn enforces_renderer_specific_hooks() {
        let (_, findings) = evaluate(
            entry("demo", true, true),
            &[(Profile::Kind, vec![valid_kustomize_job()])],
        );
        assert!(
            findings
                .iter()
                .any(|finding| finding.message.contains("[probe-job-hooks]")),
            "{findings:?}"
        );
        let (_, findings) = evaluate(
            entry("demo", false, true),
            &[(Profile::Kind, vec![valid_helm_job()])],
        );
        assert!(
            findings
                .iter()
                .any(|finding| finding.message.contains("[probe-job-hooks]")),
            "{findings:?}"
        );
    }

    #[test]
    fn rejects_second_container_and_init_container_security_gaps() {
        let mut job = valid_helm_job();
        job["spec"]["template"]["spec"]["containers"]
            .as_array_mut()
            .expect("containers")
            .push(json!({
                "name": "sidecar",
                "securityContext": {
                    "allowPrivilegeEscalation": false,
                    "runAsNonRoot": false,
                    "capabilities": {"drop": ["ALL"]},
                    "seccompProfile": {"type": "Unconfined"}
                }
            }));
        let (_, findings) = evaluate(entry("demo", true, true), &[(Profile::Kind, vec![job])]);
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert!(findings[0].message.contains("[probe-security-context]"));
        assert!(findings[0].message.contains("containers[1]"));
        assert!(findings[0].message.contains("readOnlyRootFilesystem"));
        assert!(findings[0].message.contains("runAsNonRoot"));
        assert!(findings[0].message.contains("seccompProfile"));

        let mut job = valid_helm_job();
        job["spec"]["template"]["spec"]["initContainers"][0]["securityContext"]
            .as_object_mut()
            .expect("init security context")
            .remove("allowPrivilegeEscalation");
        let (_, findings) = evaluate(entry("demo", true, true), &[(Profile::Kind, vec![job])]);
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert!(findings[0].message.contains("initContainers[0]"));
        assert!(findings[0].message.contains("allowPrivilegeEscalation"));
    }

    #[test]
    fn rejects_inherited_run_as_non_root_and_wrong_seccomp() {
        let mut job = valid_helm_job();
        job["spec"]["template"]["spec"]["securityContext"]["runAsNonRoot"] = json!(false);
        job["spec"]["template"]["spec"]["securityContext"]["seccompProfile"]["type"] =
            json!("Unconfined");
        let (_, findings) = evaluate(entry("demo", true, true), &[(Profile::Kind, vec![job])]);
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert!(findings[0].message.contains("runAsNonRoot"));
        assert!(findings[0].message.contains("seccompProfile"));
    }

    #[test]
    fn requires_explicit_automount_service_account_token_key() {
        let mut job = valid_helm_job();
        job["spec"]["template"]["spec"]
            .as_object_mut()
            .expect("pod spec")
            .remove("automountServiceAccountToken");
        let (_, findings) = evaluate(entry("demo", true, true), &[(Profile::Kind, vec![job])]);
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert!(findings[0].message.contains("[probe-automount-token]"));
        assert!(findings[0].message.contains("automountServiceAccountToken"));
    }

    #[test]
    fn rejects_hooked_probe_rbac_associated_by_service_account_and_labels() {
        let job = json!({
            "apiVersion": "batch/v1",
            "kind": "Job",
            "metadata": {
                "name": "probe",
                "labels": {
                    "app.kubernetes.io/component": "e2e-probe",
                    "e2e.uplink.io/app": "demo"
                },
                "annotations": {
                    "helm.sh/hook": "post-install,post-upgrade",
                    "helm.sh/hook-delete-policy": "before-hook-creation,hook-succeeded"
                }
            },
            "spec": {
                "activeDeadlineSeconds": 120,
                "template": {
                    "spec": {
                        "serviceAccountName": "demo-probe",
                        "automountServiceAccountToken": true,
                        "securityContext": {
                            "runAsNonRoot": true,
                            "seccompProfile": {"type": "RuntimeDefault"}
                        },
                        "containers": [{
                            "name": "probe",
                            "securityContext": {
                                "allowPrivilegeEscalation": false,
                                "readOnlyRootFilesystem": true,
                                "capabilities": {"drop": ["ALL"]}
                            }
                        }]
                    }
                }
            }
        });
        let service_account = json!({
            "apiVersion": "v1",
            "kind": "ServiceAccount",
            "metadata": {
                "name": "demo-probe",
                "namespace": "demo"
            }
        });
        let role = json!({
            "apiVersion": "rbac.authorization.k8s.io/v1",
            "kind": "Role",
            "metadata": {
                "name": "demo-probe",
                "namespace": "demo",
                "annotations": {"helm.sh/hook": "post-install"}
            }
        });
        let binding = json!({
            "apiVersion": "rbac.authorization.k8s.io/v1",
            "kind": "RoleBinding",
            "metadata": {"name": "demo-probe", "namespace": "demo"},
            "roleRef": {"kind": "Role", "name": "demo-probe"},
            "subjects": [{"kind": "ServiceAccount", "name": "demo-probe"}]
        });
        let (_, findings) = evaluate(
            entry("demo", true, true),
            &[(Profile::Kind, vec![job, service_account, role, binding])],
        );
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert!(findings[0].message.contains("[probe-rbac-hook]"));
        assert!(findings[0].message.contains("Role/demo-probe"));

        let labelled_sa = json!({
            "apiVersion": "v1",
            "kind": "ServiceAccount",
            "metadata": {
                "name": "other",
                "labels": {"e2e.uplink.io/app": "demo"},
                "annotations": {"argocd.argoproj.io/hook": "PostSync"}
            }
        });
        let (_, findings) = evaluate(
            entry("demo", false, true),
            &[(Profile::Kind, vec![valid_kustomize_job(), labelled_sa])],
        );
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert!(findings[0].message.contains("[probe-rbac-hook]"));
    }

    #[test]
    fn ignores_unassociated_rbac_and_non_probe_jobs() {
        let pod = json!({
            "apiVersion": "v1",
            "kind": "Pod",
            "metadata": {"name": "broker"}
        });
        let unrelated_rbac = json!({
            "apiVersion": "rbac.authorization.k8s.io/v1",
            "kind": "Role",
            "metadata": {
                "name": "app-role",
                "annotations": {"helm.sh/hook": "post-install"}
            }
        });
        let (_, findings) = evaluate(
            entry("demo", true, true),
            &[(Profile::Kind, vec![valid_helm_job(), pod, unrelated_rbac])],
        );
        assert!(findings.is_empty(), "{findings:?}");
    }
}
