//! Probe contract policy for opted-in catalogue applications.
//!
//! `probe: true` in chart-local e2e metadata opts an Application into the
//! shared probe checks. Its `kind` profile must render at least one probe Job;
//! every probe Job in any profile must carry the discovery labels, a positive
//! `activeDeadlineSeconds`, no `spec.selector`, renderer-specific hook
//! annotations, and the restricted pod/container security subset documented
//! in the crate README with an explicit `automountServiceAccountToken` key.
//! Probe-related RBAC and `ServiceAccounts` must render as normal resources
//! rather than hooks.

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
    /// The Application default destination namespace.
    pub(crate) namespace: String,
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
                    if is_job(document)
                        && is_probe_job(document)
                        && profile_docs.profile == Profile::Kind
                    {
                        kind_probe_jobs += 1;
                    }
                    if !is_probe_candidate(document, entry) {
                        continue;
                    }
                    if let Some(service_account) = probe_service_account_name(document) {
                        let namespace = document_namespace(document, &entry.namespace);
                        probe_service_accounts.insert((namespace, service_account.to_owned()));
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
            validate_probe_rbac(entry, profiles, &probe_service_accounts, checks, findings);
        }
    }
}

fn validate_probe_rbac(
    entry: &ProbeEntry,
    profiles: &[ProfileDocs<'_>],
    probe_service_accounts: &BTreeSet<(String, String)>,
    checks: &mut usize,
    findings: &mut Vec<Finding>,
) {
    let marked = collect_probe_rbac(
        &entry.name,
        &entry.namespace,
        profiles,
        probe_service_accounts,
    );
    if marked.is_empty() {
        return;
    }
    for profile_docs in profiles {
        for document in profile_docs.docs {
            if !is_rbac_candidate(document) {
                continue;
            }
            let Some(identity) = resource_identity(document, &entry.namespace) else {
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
                format!("app {} ({})", entry.name, profile_docs.profile.as_str()),
                format!(
                    "{kind}/{name}: probe-related RBAC/ServiceAccount must render as normal resources, never hooks (found {})",
                    hook_annotations.join(", ")
                ),
            ));
        }
    }
}

fn is_job(document: &Value) -> bool {
    document.get("kind").and_then(Value::as_str) == Some("Job")
}

fn is_probe_job(document: &Value) -> bool {
    is_job(document)
        && document
            .pointer("/metadata/labels")
            .and_then(Value::as_object)
            .and_then(|labels| labels.get(PROBE_COMPONENT_LABEL))
            .and_then(Value::as_str)
            == Some(PROBE_COMPONENT_VALUE)
}

fn is_probe_candidate(document: &Value, entry: &ProbeEntry) -> bool {
    if !is_job(document) {
        return false;
    }
    if is_probe_job(document) {
        return true;
    }
    let labels = document
        .pointer("/metadata/labels")
        .and_then(Value::as_object);
    if labels
        .and_then(|labels| labels.get(PROBE_APP_LABEL))
        .and_then(Value::as_str)
        == Some(entry.name.as_str())
    {
        return true;
    }
    entry.probe
        && has_expected_probe_hook(
            document
                .pointer("/metadata/annotations")
                .and_then(Value::as_object),
            entry.helm,
        )
}

fn has_expected_probe_hook(
    annotations: Option<&serde_json::Map<String, Value>>,
    helm: bool,
) -> bool {
    let (key, expected) = if helm {
        ("helm.sh/hook", &["post-install", "post-upgrade"][..])
    } else {
        ("argocd.argoproj.io/hook", &["PostSync"][..])
    };
    let expected_set: BTreeSet<String> = expected.iter().map(|value| (*value).to_owned()).collect();
    annotation_tokens(annotations.and_then(|values| values.get(key))).as_ref()
        == Some(&expected_set)
}

fn document_namespace(document: &Value, default_namespace: &str) -> String {
    document
        .pointer("/metadata/namespace")
        .and_then(Value::as_str)
        .filter(|namespace| !namespace.is_empty())
        .unwrap_or(default_namespace)
        .to_owned()
}

fn probe_service_account_name(document: &Value) -> Option<&str> {
    let pod = document.pointer("/spec/template/spec")?;
    pod.get("serviceAccountName")
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty())
        .or_else(|| {
            pod.get("serviceAccount")
                .and_then(Value::as_str)
                .filter(|name| !name.is_empty())
        })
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
    let component = labels
        .and_then(|labels| labels.get(PROBE_COMPONENT_LABEL))
        .and_then(Value::as_str);
    let app_label = labels
        .and_then(|labels| labels.get(PROBE_APP_LABEL))
        .and_then(Value::as_str);
    let mut label_issues = Vec::new();
    if component != Some(PROBE_COMPONENT_VALUE) {
        label_issues.push(format!(
            "metadata.labels[{PROBE_COMPONENT_LABEL:?}] must be {PROBE_COMPONENT_VALUE:?} (found {component:?})"
        ));
    }
    if app_label != Some(app) {
        label_issues.push(format!(
            "metadata.labels[{PROBE_APP_LABEL:?}] must be {app:?} (found {app_label:?})"
        ));
    }
    if !label_issues.is_empty() {
        findings.push(policy_finding(
            "probe-job-label",
            subject.clone(),
            format!("Job/{name}: {}", label_issues.join("; ")),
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
    let automount = pod_spec.and_then(|spec| spec.get("automountServiceAccountToken"));
    let uses_service_account = pod_spec
        .and_then(|spec| spec.get("serviceAccountName"))
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty())
        .or_else(|| {
            pod_spec
                .and_then(|spec| spec.get("serviceAccount"))
                .and_then(Value::as_str)
                .filter(|name| !name.is_empty())
        })
        .is_some();
    match automount.and_then(Value::as_bool) {
        Some(true) if !uses_service_account => findings.push(policy_finding(
            "probe-automount-token",
            subject.clone(),
            format!(
                "Job/{job_name}: spec.template.spec.automountServiceAccountToken may be true only when the probe explicitly uses a ServiceAccount (serviceAccountName or deprecated serviceAccount)"
            ),
        )),
        Some(_) => {}
        None => findings.push(policy_finding(
            "probe-automount-token",
            subject.clone(),
            format!(
                "Job/{job_name}: spec.template.spec must carry an explicit boolean automountServiceAccountToken key"
            ),
        )),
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
    validate_pod_context(pod_spec, pod_security_context, &mut violations);
    validate_containers(pod_spec, pod_security_context, &mut violations);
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

fn validate_pod_context(
    pod_spec: &serde_json::Map<String, Value>,
    pod_security_context: Option<&serde_json::Map<String, Value>>,
    violations: &mut Vec<String>,
) {
    for key in ["hostNetwork", "hostPID", "hostIPC", "hostUsers"] {
        if pod_spec.get(key).and_then(Value::as_bool) == Some(true) {
            violations.push(format!("spec.{key} must not be true"));
        }
    }
    if pod_security_context
        .and_then(|security| security.get("runAsUser"))
        .and_then(Value::as_i64)
        == Some(0)
    {
        violations.push("pod securityContext.runAsUser must not be 0".to_owned());
    }
    if pod_security_context
        .and_then(|security| security.get("runAsNonRoot"))
        .and_then(Value::as_bool)
        == Some(false)
    {
        violations.push("pod securityContext.runAsNonRoot must not be false".to_owned());
    }
    if let Some(profile) = pod_security_context
        .and_then(|security| security.get("seccompProfile"))
        .filter(|value| !value.is_null())
        && profile.get("type").and_then(Value::as_str) != Some("RuntimeDefault")
    {
        violations
            .push("pod securityContext.seccompProfile.type must be RuntimeDefault".to_owned());
    }
    if let Some(volumes) = pod_spec.get("volumes").filter(|value| !value.is_null()) {
        match volumes.as_array() {
            Some(entries) => {
                for (index, volume) in entries.iter().enumerate() {
                    if volume.get("hostPath").is_some_and(|path| !path.is_null()) {
                        violations.push(format!("volumes[{index}] must not use hostPath"));
                    }
                }
            }
            None => violations.push("spec.template.spec.volumes must be an array".to_owned()),
        }
    }
}

fn validate_containers(
    pod_spec: &serde_json::Map<String, Value>,
    pod_security_context: Option<&serde_json::Map<String, Value>>,
    violations: &mut Vec<String>,
) {
    match pod_spec.get("containers").and_then(Value::as_array) {
        Some(containers) if !containers.is_empty() => {
            for (index, container) in containers.iter().enumerate() {
                validate_container(
                    "containers",
                    index,
                    container,
                    pod_security_context,
                    violations,
                );
            }
        }
        _ => violations
            .push("spec.template.spec.containers must contain at least one container".to_owned()),
    }
    for field in ["initContainers", "ephemeralContainers"] {
        validate_optional_container_list(pod_spec, field, pod_security_context, violations);
    }
}

fn validate_optional_container_list(
    pod_spec: &serde_json::Map<String, Value>,
    field: &str,
    pod_security_context: Option<&serde_json::Map<String, Value>>,
    violations: &mut Vec<String>,
) {
    let Some(value) = pod_spec.get(field).filter(|value| !value.is_null()) else {
        return;
    };
    match value.as_array() {
        Some(entries) => {
            for (index, container) in entries.iter().enumerate() {
                validate_container(field, index, container, pod_security_context, violations);
            }
        }
        None => violations.push(format!("spec.template.spec.{field} must be an array")),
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
    if container_security_context
        .and_then(|security| security.get("privileged"))
        .and_then(Value::as_bool)
        == Some(true)
    {
        violations.push(format!(
            "{label}: securityContext.privileged must not be true"
        ));
    }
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
    if effective_i64(
        container_security_context,
        pod_security_context,
        "runAsUser",
    ) == Some(0)
    {
        violations.push(format!(
            "{label}: effective runAsUser must not be 0 (on the pod or container)"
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
    validate_capabilities(&label, container_security_context, violations);
    if effective_seccomp(container_security_context, pod_security_context) != Some("RuntimeDefault")
    {
        violations.push(format!(
            "{label}: seccompProfile.type must be RuntimeDefault (on the pod or container)"
        ));
    }
    validate_container_ports(&label, container_object, violations);
}

fn validate_capabilities(
    label: &str,
    container_security_context: Option<&serde_json::Map<String, Value>>,
    violations: &mut Vec<String>,
) {
    let capabilities = container_security_context
        .and_then(|security| security.get("capabilities"))
        .and_then(Value::as_object);
    let drops_all = capabilities
        .and_then(|capabilities| capabilities.get("drop"))
        .and_then(Value::as_array)
        .is_some_and(|drops| drops.iter().any(|drop| drop.as_str() == Some("ALL")));
    if !drops_all {
        violations.push(format!(
            "{label}: securityContext.capabilities.drop must include \"ALL\""
        ));
    }
    let Some(added) = capabilities
        .and_then(|capabilities| capabilities.get("add"))
        .filter(|value| !value.is_null())
    else {
        return;
    };
    match added.as_array() {
        Some(entries) => {
            for entry in entries {
                if entry.as_str() != Some("NET_BIND_SERVICE") {
                    violations.push(format!(
                        "{label}: securityContext.capabilities.add may only add NET_BIND_SERVICE (found {entry})"
                    ));
                }
            }
        }
        None => violations.push(format!(
            "{label}: securityContext.capabilities.add must be an array"
        )),
    }
}

fn validate_container_ports(
    label: &str,
    container_object: &serde_json::Map<String, Value>,
    violations: &mut Vec<String>,
) {
    let Some(ports) = container_object.get("ports").and_then(Value::as_array) else {
        return;
    };
    for (port_index, port) in ports.iter().enumerate() {
        if let Some(host_port) = port
            .get("hostPort")
            .and_then(Value::as_i64)
            .filter(|host_port| *host_port != 0)
        {
            violations.push(format!(
                "{label}: ports[{port_index}].hostPort must not be set (found {host_port})"
            ));
        }
    }
}

fn inherited_bool(
    container_security_context: Option<&serde_json::Map<String, Value>>,
    pod_security_context: Option<&serde_json::Map<String, Value>>,
    key: &str,
) -> Option<bool> {
    if let Some(value) = container_security_context
        .and_then(|security| security.get(key))
        .filter(|value| !value.is_null())
    {
        return value.as_bool();
    }
    pod_security_context
        .and_then(|security| security.get(key))
        .filter(|value| !value.is_null())
        .and_then(Value::as_bool)
}

fn effective_i64(
    container_security_context: Option<&serde_json::Map<String, Value>>,
    pod_security_context: Option<&serde_json::Map<String, Value>>,
    key: &str,
) -> Option<i64> {
    if let Some(value) = container_security_context
        .and_then(|security| security.get(key))
        .filter(|value| !value.is_null())
    {
        return value.as_i64();
    }
    pod_security_context
        .and_then(|security| security.get(key))
        .filter(|value| !value.is_null())
        .and_then(Value::as_i64)
}

fn effective_seccomp(
    container_security_context: Option<&serde_json::Map<String, Value>>,
    pod_security_context: Option<&serde_json::Map<String, Value>>,
) -> Option<&'static str> {
    let source = if let Some(profile) = container_security_context
        .and_then(|security| security.get("seccompProfile"))
        .filter(|value| !value.is_null())
    {
        profile
    } else {
        pod_security_context
            .and_then(|security| security.get("seccompProfile"))
            .filter(|value| !value.is_null())?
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

fn is_cluster_rbac_kind(document: &Value) -> bool {
    matches!(
        document.get("kind").and_then(Value::as_str),
        Some("ClusterRole" | "ClusterRoleBinding")
    )
}

fn resource_identity(document: &Value, default_namespace: &str) -> Option<String> {
    let kind = document.get("kind").and_then(Value::as_str)?;
    let name = document.pointer("/metadata/name").and_then(Value::as_str)?;
    let namespace = if is_cluster_rbac_kind(document) {
        document
            .pointer("/metadata/namespace")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    } else {
        document_namespace(document, default_namespace)
    };
    Some(format!("{kind}|{namespace}|{name}"))
}

fn collect_probe_rbac(
    app: &str,
    default_namespace: &str,
    profiles: &[ProfileDocs<'_>],
    probe_service_accounts: &BTreeSet<(String, String)>,
) -> BTreeSet<String> {
    let candidates: Vec<&Value> = profiles
        .iter()
        .flat_map(|profile| profile.docs.iter())
        .filter(|document| is_rbac_candidate(document))
        .collect();
    let mut marked = BTreeSet::new();
    for document in &candidates {
        let identity = resource_identity(document, default_namespace);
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
                .is_some_and(|name| {
                    let namespace = document_namespace(document, default_namespace);
                    probe_service_accounts.contains(&(namespace, name.to_owned()))
                });
        let subject_match = matches!(
            document.get("kind").and_then(Value::as_str),
            Some("RoleBinding" | "ClusterRoleBinding")
        ) && document
            .get("subjects")
            .and_then(Value::as_array)
            .is_some_and(|subjects| {
                let binding_namespace = document_namespace(document, default_namespace);
                subjects.iter().any(|subject| {
                    if subject.get("kind").and_then(Value::as_str) != Some("ServiceAccount") {
                        return false;
                    }
                    let Some(name) = subject.get("name").and_then(Value::as_str) else {
                        return false;
                    };
                    let namespace = subject
                        .get("namespace")
                        .and_then(Value::as_str)
                        .filter(|namespace| !namespace.is_empty())
                        .unwrap_or(&binding_namespace);
                    probe_service_accounts.contains(&(namespace.to_owned(), name.to_owned()))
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
            let Some(identity) = resource_identity(document, default_namespace) else {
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
            let binding_namespace = document_namespace(document, default_namespace);
            for role in &candidates {
                if role.get("kind").and_then(Value::as_str) != role_kind {
                    continue;
                }
                if role.pointer("/metadata/name").and_then(Value::as_str) != role_name {
                    continue;
                }
                if role_kind == Some("Role")
                    && document_namespace(role, default_namespace) != binding_namespace
                {
                    continue;
                }
                if let Some(role_identity) = resource_identity(role, default_namespace)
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
            namespace: "demo".to_owned(),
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
    #[test]
    fn enforces_automount_token_value_semantics() {
        let mut job = valid_helm_job();
        job["spec"]["template"]["spec"]["automountServiceAccountToken"] = json!(true);
        let (_, findings) = evaluate(entry("demo", true, true), &[(Profile::Kind, vec![job])]);
        assert!(
            findings
                .iter()
                .any(|finding| finding.message.contains("[probe-automount-token]")),
            "{findings:?}"
        );

        let mut job = valid_helm_job();
        job["spec"]["template"]["spec"]["automountServiceAccountToken"] = json!(true);
        job["spec"]["template"]["spec"]["serviceAccountName"] = json!("probe-sa");
        let (_, findings) = evaluate(entry("demo", true, true), &[(Profile::Kind, vec![job])]);
        assert!(findings.is_empty(), "{findings:?}");

        let mut job = valid_helm_job();
        job["spec"]["template"]["spec"]["automountServiceAccountToken"] = json!(true);
        job["spec"]["template"]["spec"]["serviceAccount"] = json!("probe-alias");
        let (_, findings) = evaluate(entry("demo", true, true), &[(Profile::Kind, vec![job])]);
        assert!(findings.is_empty(), "{findings:?}");
    }

    #[test]
    fn associates_probe_rbac_with_namespaced_service_accounts_and_alias() {
        let mut job = valid_helm_job();
        job["metadata"]["namespace"] = json!("demo");
        job["spec"]["template"]["spec"]["serviceAccount"] = json!("probe-alias");
        let role = json!({
            "apiVersion": "rbac.authorization.k8s.io/v1",
            "kind": "Role",
            "metadata": {
                "name": "demo-role",
                "namespace": "demo",
                "annotations": {"helm.sh/hook": "post-install"}
            }
        });
        let binding = json!({
            "apiVersion": "rbac.authorization.k8s.io/v1",
            "kind": "RoleBinding",
            "metadata": {"name": "demo-binding", "namespace": "demo"},
            "roleRef": {"kind": "Role", "name": "demo-role"},
            "subjects": [{"kind": "ServiceAccount", "name": "probe-alias"}]
        });
        let (_, findings) = evaluate(
            entry("demo", true, true),
            &[(Profile::Kind, vec![job.clone(), role.clone(), binding])],
        );
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert!(findings[0].message.contains("Role/demo-role"));

        let other_namespace_sa = json!({
            "apiVersion": "v1",
            "kind": "ServiceAccount",
            "metadata": {
                "name": "probe-alias",
                "namespace": "other",
                "annotations": {"helm.sh/hook": "post-install"}
            }
        });
        let (_, findings) = evaluate(
            entry("demo", true, true),
            &[(Profile::Kind, vec![job.clone(), other_namespace_sa])],
        );
        assert!(findings.is_empty(), "{findings:?}");

        let wrong_namespace_binding = json!({
            "apiVersion": "rbac.authorization.k8s.io/v1",
            "kind": "RoleBinding",
            "metadata": {"name": "demo-binding", "namespace": "demo"},
            "roleRef": {"kind": "Role", "name": "demo-role"},
            "subjects": [{"kind": "ServiceAccount", "name": "probe-alias", "namespace": "other"}]
        });
        let (_, findings) = evaluate(
            entry("demo", true, true),
            &[(Profile::Kind, vec![job, role, wrong_namespace_binding])],
        );
        assert!(findings.is_empty(), "{findings:?}");
    }

    #[test]
    fn rejects_explicit_non_restricted_pod_settings() {
        type Mutation = (&'static str, fn(&mut Value));
        let mutations: Vec<Mutation> = vec![
            ("privileged", |job| {
                job["spec"]["template"]["spec"]["containers"][0]["securityContext"]["privileged"] =
                    json!(true);
            }),
            ("hostNetwork", |job| {
                job["spec"]["template"]["spec"]["hostNetwork"] = json!(true);
            }),
            ("hostPath", |job| {
                job["spec"]["template"]["spec"]["volumes"] = json!([
                    {"name": "host", "hostPath": {"path": "/var/run/containerd"}}
                ]);
            }),
            ("hostPort", |job| {
                job["spec"]["template"]["spec"]["containers"][0]["ports"] =
                    json!([{"containerPort": 8080, "hostPort": 8080}]);
            }),
            ("pod-run-as-user-zero", |job| {
                job["spec"]["template"]["spec"]["securityContext"]["runAsUser"] = json!(0);
            }),
            ("pod-run-as-non-root-false", |job| {
                job["spec"]["template"]["spec"]["securityContext"]["runAsNonRoot"] = json!(false);
                job["spec"]["template"]["spec"]["containers"][0]["securityContext"]["runAsNonRoot"] =
                    json!(true);
            }),
            ("pod-seccomp-unconfined", |job| {
                job["spec"]["template"]["spec"]["securityContext"]["seccompProfile"]["type"] =
                    json!("Unconfined");
            }),
            ("container-run-as-user-zero", |job| {
                job["spec"]["template"]["spec"]["containers"][0]["securityContext"]["runAsUser"] =
                    json!(0);
            }),
            ("capabilities-add", |job| {
                job["spec"]["template"]["spec"]["containers"][0]["securityContext"]["capabilities"]
                    ["add"] = json!(["NET_ADMIN"]);
            }),
            ("ephemeral-container", |job| {
                job["spec"]["template"]["spec"]["ephemeralContainers"] = json!([{"name": "debug"}]);
            }),
        ];
        for (label, mutate) in mutations {
            let mut job = valid_helm_job();
            mutate(&mut job);
            let (_, findings) = evaluate(entry("demo", true, true), &[(Profile::Kind, vec![job])]);
            assert!(
                findings
                    .iter()
                    .any(|finding| finding.message.contains("[probe-security-context]")),
                "{label}: {findings:?}"
            );
        }
    }

    #[test]
    fn allows_net_bind_service_and_ignores_null_inherited_fields() {
        let mut job = valid_helm_job();
        job["spec"]["template"]["spec"]["containers"][0]["securityContext"]["capabilities"]["add"] =
            json!(["NET_BIND_SERVICE"]);
        job["spec"]["template"]["spec"]["containers"][0]["securityContext"]["runAsNonRoot"] =
            json!(null);
        job["spec"]["template"]["spec"]["containers"][0]["securityContext"]["seccompProfile"] =
            json!(null);
        job["spec"]["template"]["spec"]["initContainers"] = json!(null);
        let (_, findings) = evaluate(entry("demo", true, true), &[(Profile::Kind, vec![job])]);
        assert!(findings.is_empty(), "{findings:?}");
    }

    #[test]
    fn discovers_probe_jobs_with_missing_component_label_or_hook_only() {
        let mut job = valid_helm_job();
        job["metadata"]["labels"]
            .as_object_mut()
            .expect("labels")
            .remove("app.kubernetes.io/component");
        let (_, findings) = evaluate(entry("demo", true, true), &[(Profile::Kind, vec![job])]);
        assert!(
            findings
                .iter()
                .any(|finding| finding.message.contains("[probe-job-label]"))
        );
        assert!(
            findings
                .iter()
                .any(|finding| finding.message.contains("[probe-scope]"))
        );

        let mut hook_only = valid_helm_job();
        hook_only["metadata"]["labels"] = json!({});
        let (_, findings) = evaluate(
            entry("demo", true, true),
            &[(Profile::Kind, vec![hook_only.clone()])],
        );
        assert!(
            findings
                .iter()
                .any(|finding| finding.message.contains("[probe-job-label]"))
        );
        let (_, findings) = evaluate(
            entry("demo", true, false),
            &[(Profile::Kind, vec![hook_only])],
        );
        assert!(findings.is_empty(), "{findings:?}");
    }
}
