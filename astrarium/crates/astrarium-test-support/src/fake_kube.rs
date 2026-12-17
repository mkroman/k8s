//! A scriptable in-memory Kubernetes API for orchestration tests.

use std::collections::{HashSet, VecDeque};
use std::sync::{Mutex, MutexGuard};

use kube::api::ApiResource;
use kube::core::{DynamicObject, GroupVersionKind};
use serde_json::Value;

use astrarium_kube::kube as kube_api;
use astrarium_kube::kube::{
    APPLICATION, ApplyOptions, DeleteOptions, ExecOutput, ExecRequest, KubeApi, KubeError,
    LogRequest, NAMESPACE, ObjectReference, PERSISTENT_VOLUME_CLAIM, POD, ProxyRequest,
    ResourceKey, ResourceType,
};
use astrarium_suite::BoxFuture;

/// One recorded server-side apply.
#[derive(Clone, Debug)]
pub struct ApplyCall {
    /// The object identity.
    pub key: ResourceKey,
    /// The applied object.
    pub object: DynamicObject,
    /// The apply options.
    pub options: ApplyOptions,
}

/// One recorded dynamic server-side apply.
#[derive(Clone, Debug)]
pub struct DynamicApplyCall {
    /// The applied object.
    pub object: DynamicObject,
    /// The apply options.
    pub options: ApplyOptions,
}

/// One recorded delete request.
#[derive(Clone, Debug)]
pub struct DeleteCall {
    /// The deleted object's identity.
    pub key: ResourceKey,
    /// The delete options.
    pub options: DeleteOptions,
}

/// A scriptable in-memory [`KubeApi`].
///
/// The fake records every write and returns scripted answers for the reads that
/// orchestration code polls. Reads are either steady or queued:
///
/// - `get(Application)` consumes queued statuses and repeats the last one;
/// - `get_object` consumes queued existence answers and repeats the last one;
///   references registered with [`FakeKubeApi::with_object`] are present when
///   no answers are queued;
/// - `get` and `get_object` return concrete objects registered with
///   [`FakeKubeApi::with_object_data`];
/// - `list(Pod)` consumes queued batches and falls back to the steady pods from
///   [`FakeKubeApi::with_pod`];
/// - `list(PersistentVolumeClaim)` consumes queued batches and then returns an
///   empty list.
///
/// Every method takes `&self`, so the fake is safe to share between tasks.
#[derive(Debug, Default)]
pub struct FakeKubeApi {
    state: Mutex<FakeState>,
}

#[derive(Debug, Default)]
struct FakeState {
    applied: Vec<ApplyCall>,
    dynamic_applied: Vec<DynamicApplyCall>,
    deletes: Vec<DeleteCall>,
    execs: Vec<ExecRequest>,
    proxies: Vec<ProxyRequest>,
    proxy_response: Option<String>,
    marker: Option<String>,
    application_statuses: VecDeque<Value>,
    application_gets: usize,
    objects: Vec<ObjectReference>,
    object_data: Vec<DynamicObject>,
    resource_exists: VecDeque<bool>,
    object_gets: usize,
    namespaces: HashSet<String>,
    pods: Vec<DynamicObject>,
    pod_batches: VecDeque<Vec<DynamicObject>>,
    pvc_batches: VecDeque<Vec<DynamicObject>>,
}

impl FakeKubeApi {
    /// Creates a fake with no scripted responses.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Queues an Argo CD Application status for the next
    /// [`KubeApi::get`] of an Application.
    ///
    /// Statuses are consumed in order; the last queued status repeats once the
    /// queue is down to one entry.
    #[must_use]
    pub fn with_application_status(self, status: Value) -> Self {
        self.lock().application_statuses.push_back(status);
        self
    }

    /// Queues an existence answer for the next [`KubeApi::get_object`].
    ///
    /// Answers are consumed in order; the last queued answer repeats. Queued
    /// answers take precedence over objects registered with
    /// [`FakeKubeApi::with_object`].
    #[must_use]
    pub fn with_resource_exists(self, exists: bool) -> Self {
        self.lock().resource_exists.push_back(exists);
        self
    }

    /// Marks an object as existing for [`KubeApi::get_object`].
    ///
    /// Registered objects stay present for every request. Queued
    /// [`FakeKubeApi::with_resource_exists`] answers take precedence when both
    /// are configured.
    #[must_use]
    pub fn with_object(self, reference: ObjectReference) -> Self {
        self.lock().objects.push(reference);
        self
    }

    /// Registers a concrete object that [`KubeApi::get`] and
    /// [`KubeApi::get_object`] return.
    ///
    /// Objects are matched by `apiVersion`, `kind`, namespace and name. Queued
    /// [`FakeKubeApi::with_resource_exists`] answers still take precedence for
    /// [`KubeApi::get_object`].
    #[must_use]
    pub fn with_object_data(self, object: DynamicObject) -> Self {
        self.lock().object_data.push(object);
        self
    }

    /// Marks a namespace as existing for [`KubeApi::get`].
    #[must_use]
    pub fn with_namespace(self, name: impl Into<String>) -> Self {
        let name: String = name.into();
        self.lock().namespaces.insert(name);
        self
    }

    /// Adds a pod that every [`KubeApi::list`] of pods returns.
    ///
    /// Steady pods are filtered by namespace and returned only when no scripted
    /// pod batch is queued. `restarts` and `reason` populate the pod's first
    /// container status so a test can model a crash loop.
    #[must_use]
    pub fn with_pod(
        self,
        namespace: impl Into<String>,
        name: impl Into<String>,
        restarts: i64,
        reason: Option<&str>,
    ) -> Self {
        let namespace: String = namespace.into();
        let name: String = name.into();
        let mut pod = kube_api::object(POD, Some(&namespace), &name);
        pod.data = serde_json::json!({
            "status": {
                "containerStatuses": [{
                    "name": "app",
                    "restartCount": restarts,
                    "state": {"waiting": {"reason": reason.unwrap_or("")}},
                }],
            },
        });
        self.lock().pods.push(pod);
        self
    }

    /// Queues one pod listing.
    ///
    /// Batches are returned in order before the steady pods, which lets the
    /// upgrade test model a `StatefulSet` replacing its pod.
    #[must_use]
    pub fn push_pod_batch(self, pods: Vec<DynamicObject>) -> Self {
        self.lock().pod_batches.push_back(pods);
        self
    }

    /// Queues one `PersistentVolumeClaim` listing.
    #[must_use]
    pub fn push_pvc_batch(self, claims: Vec<DynamicObject>) -> Self {
        self.lock().pvc_batches.push_back(claims);
        self
    }

    /// Sets the value returned by an exec whose command starts with `cat`.
    #[must_use]
    pub fn with_marker(self, marker: impl Into<String>) -> Self {
        let marker: String = marker.into();
        self.lock().marker = Some(marker);
        self
    }

    /// Sets the body returned by [`KubeApi::service_proxy`].
    ///
    /// The default body is `{}`.
    #[must_use]
    pub fn with_proxy_response(self, response: impl Into<String>) -> Self {
        let response: String = response.into();
        self.lock().proxy_response = Some(response);
        self
    }

    /// Returns every recorded apply in order.
    #[must_use]
    pub fn applied(&self) -> Vec<ApplyCall> {
        self.lock().applied.clone()
    }

    /// Returns every recorded dynamic apply in order.
    #[must_use]
    pub fn dynamic_applied(&self) -> Vec<DynamicApplyCall> {
        self.lock().dynamic_applied.clone()
    }

    /// Returns every recorded delete in order.
    #[must_use]
    pub fn deletes(&self) -> Vec<DeleteCall> {
        self.lock().deletes.clone()
    }

    /// Returns every recorded exec request in order.
    #[must_use]
    pub fn execs(&self) -> Vec<ExecRequest> {
        self.lock().execs.clone()
    }

    /// Returns every recorded service proxy request in order.
    #[must_use]
    pub fn proxy_requests(&self) -> Vec<ProxyRequest> {
        self.lock().proxies.clone()
    }

    /// Returns the number of Application reads.
    #[must_use]
    pub fn application_gets(&self) -> usize {
        self.lock().application_gets
    }

    /// Returns the number of [`KubeApi::get_object`] calls.
    #[must_use]
    pub fn object_gets(&self) -> usize {
        self.lock().object_gets
    }

    /// Returns the steady pods that have not been deleted.
    #[must_use]
    pub fn pods(&self) -> Vec<DynamicObject> {
        self.lock().pods.clone()
    }

    fn lock(&self) -> MutexGuard<'_, FakeState> {
        self.state.lock().expect("fake kube mutex poisoned")
    }
}

impl KubeApi for FakeKubeApi {
    fn apply(
        &self,
        key: ResourceKey,
        object: DynamicObject,
        options: ApplyOptions,
    ) -> BoxFuture<'_, Result<DynamicObject, KubeError>> {
        Box::pin(async move {
            self.lock().applied.push(ApplyCall {
                key,
                object: object.clone(),
                options,
            });
            Ok(object)
        })
    }

    fn apply_dynamic(
        &self,
        object: DynamicObject,
        options: ApplyOptions,
    ) -> BoxFuture<'_, Result<DynamicObject, KubeError>> {
        Box::pin(async move {
            self.lock().dynamic_applied.push(DynamicApplyCall {
                object: object.clone(),
                options,
            });
            Ok(object)
        })
    }

    fn get(&self, key: ResourceKey) -> BoxFuture<'_, Result<Option<DynamicObject>, KubeError>> {
        Box::pin(async move {
            let mut state = self.lock();
            if key.resource == APPLICATION {
                state.application_gets += 1;
                if let Some(status) = next_scripted(&mut state.application_statuses) {
                    let mut object = DynamicObject::new(&key.name, &key.resource.api_resource());
                    object.metadata.namespace.clone_from(&key.namespace);
                    object.data = serde_json::json!({"status": status});
                    return Ok(Some(object));
                }
            } else if key.resource == NAMESPACE && state.namespaces.contains(&key.name) {
                let namespace = key.namespace.as_deref();
                return Ok(Some(kube_api::object(NAMESPACE, namespace, &key.name)));
            } else if let Some(object) = state
                .object_data
                .iter()
                .find(|object| matches_key(object, &key))
            {
                return Ok(Some(object.clone()));
            }
            drop(state);
            Ok(None)
        })
    }

    fn get_object(
        &self,
        reference: ObjectReference,
    ) -> BoxFuture<'_, Result<Option<DynamicObject>, KubeError>> {
        Box::pin(async move {
            let mut state = self.lock();
            state.object_gets += 1;
            let exists = if state.resource_exists.is_empty() {
                state.objects.contains(&reference)
                    || state
                        .object_data
                        .iter()
                        .any(|object| matches_reference(object, &reference))
            } else {
                next_scripted(&mut state.resource_exists).unwrap_or(false)
            };
            if !exists {
                return Ok(None);
            }
            if let Some(object) = state
                .object_data
                .iter()
                .find(|object| matches_reference(object, &reference))
            {
                return Ok(Some(object.clone()));
            }
            drop(state);
            let api_resource = ApiResource::from_gvk_with_plural(
                &GroupVersionKind::gvk("", "v1", "Object"),
                "objects",
            );
            let mut object = DynamicObject::new(&reference.name, &api_resource);
            object.metadata.namespace.clone_from(&reference.namespace);
            Ok(Some(object))
        })
    }

    fn service_proxy(&self, request: ProxyRequest) -> BoxFuture<'_, Result<String, KubeError>> {
        Box::pin(async move {
            let response = {
                let mut state = self.lock();
                state.proxies.push(request);
                state
                    .proxy_response
                    .clone()
                    .unwrap_or_else(|| "{}".to_owned())
            };
            Ok(response)
        })
    }

    fn list(
        &self,
        resource: ResourceType,
        namespace: Option<String>,
        _label_selector: Option<String>,
    ) -> BoxFuture<'_, Result<Vec<DynamicObject>, KubeError>> {
        Box::pin(async move {
            let mut state = self.lock();
            if resource == POD {
                if let Some(batch) = state.pod_batches.pop_front() {
                    return Ok(batch);
                }
                return Ok(state
                    .pods
                    .iter()
                    .filter(|pod| {
                        namespace.as_deref().is_none_or(|namespace| {
                            pod.metadata.namespace.as_deref() == Some(namespace)
                        })
                    })
                    .cloned()
                    .collect());
            }
            if resource == PERSISTENT_VOLUME_CLAIM {
                return Ok(state.pvc_batches.pop_front().unwrap_or_default());
            }
            drop(state);
            Ok(Vec::new())
        })
    }

    fn delete(
        &self,
        key: ResourceKey,
        options: DeleteOptions,
    ) -> BoxFuture<'_, Result<(), KubeError>> {
        Box::pin(async move {
            let mut state = self.lock();
            state
                .pods
                .retain(|pod| pod.metadata.name.as_deref() != Some(key.name.as_str()));
            if key.resource == NAMESPACE {
                state.namespaces.remove(&key.name);
            }
            state.deletes.push(DeleteCall { key, options });
            drop(state);
            Ok(())
        })
    }

    fn logs(&self, _request: LogRequest) -> BoxFuture<'_, Result<String, KubeError>> {
        Box::pin(async { Ok(String::new()) })
    }

    fn exec(&self, request: ExecRequest) -> BoxFuture<'_, Result<ExecOutput, KubeError>> {
        Box::pin(async move {
            let stdout = {
                let mut state = self.lock();
                let stdout = if request.command.first().map(String::as_str) == Some("cat") {
                    state.marker.clone().unwrap_or_default()
                } else {
                    String::new()
                };
                state.execs.push(request);
                stdout
            };
            Ok(ExecOutput {
                stdout,
                stderr: String::new(),
                success: true,
            })
        })
    }
}

/// Returns whether a concrete object answers `key`.
fn matches_key(object: &DynamicObject, key: &ResourceKey) -> bool {
    object.types.as_ref().is_some_and(|types| {
        types.api_version == key.resource.api_version()
            && types.kind == key.resource.kind
            && object.metadata.name.as_deref() == Some(key.name.as_str())
            && object.metadata.namespace == key.namespace
    })
}

/// Returns whether a concrete object answers `reference`.
fn matches_reference(object: &DynamicObject, reference: &ObjectReference) -> bool {
    object.types.as_ref().is_some_and(|types| {
        types.api_version == reference.api_version
            && types.kind == reference.kind
            && object.metadata.name.as_deref() == Some(reference.name.as_str())
            && object.metadata.namespace == reference.namespace
    })
}

/// Pops the next scripted value, repeating the last entry.
fn next_scripted<T: Clone>(queue: &mut VecDeque<T>) -> Option<T> {
    match queue.len() {
        0 => None,
        1 => queue.front().cloned(),
        _ => queue.pop_front(),
    }
}
