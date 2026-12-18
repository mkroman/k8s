#!/usr/bin/env python3
"""Validate Vector configuration contracts that are easy to regress.

The script renders the Vector chart for each role and environment, validates
the resulting Vector configuration with the pinned CLI, and checks the wiring
that the e2e health check cannot see.

Run from the repository root:

    python3 hack/ci/test-vector-config.py

Requires: helm, vector, PyYAML. Helm repositories must already be registered;
CI reads them from hack/e2e/apps.yaml.
"""

from __future__ import annotations

import json
import shutil
import subprocess
import sys
import tempfile
from dataclasses import dataclass
from pathlib import Path
from typing import Any, Sequence

import yaml

REPO_ROOT = Path(__file__).resolve().parents[2]
VECTOR_CHART = REPO_ROOT / "vector"
QUICKWIT_CHART = REPO_ROOT / "quickwit"
HELM = shutil.which("helm")
VECTOR = shutil.which("vector")

NAMESPACE = "vector"
CONFIG_MAP_KEY = "vector.yaml"
PROMETHEUS_API_VERSION = "monitoring.coreos.com/v1"

YamlDocument = dict[str, Any]


# ---------------------------------------------------------------------------
# Process and assertion helpers
# ---------------------------------------------------------------------------


def fail(message: str) -> None:
    raise AssertionError(message)


def require(condition: bool, message: str) -> None:
    if not condition:
        fail(message)


def require_equal(actual: object, expected: object, message: str) -> None:
    if actual != expected:
        fail(f"{message}: expected {expected!r}, got {actual!r}")


def require_contains(values: Sequence[object], expected: object, message: str) -> None:
    if expected not in values:
        fail(f"{message}: expected {expected!r}, got {list(values)!r}")


def run(command: Sequence[str], cwd: Path | None = None) -> str:
    result = subprocess.run(
        command,
        cwd=cwd,
        check=False,
        text=True,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
    )
    if result.returncode != 0:
        details = result.stderr.strip() or result.stdout.strip()
        fail("command failed: " + " ".join(command) + "\n" + details)
    return result.stdout


def load_yaml_documents(text: str) -> tuple[YamlDocument, ...]:
    documents = tuple(
        document for document in yaml.safe_load_all(text) if document is not None
    )
    if not documents:
        fail("YAML contained no documents")
    return documents


def load_yaml_file(path: Path) -> tuple[YamlDocument, ...]:
    return load_yaml_documents(path.read_text(encoding="utf-8"))


# ---------------------------------------------------------------------------
# Release model
# ---------------------------------------------------------------------------


@dataclass(frozen=True)
class Manifests:
    """Documents rendered for a single Helm release."""

    release: str
    documents: tuple[YamlDocument, ...]

    def find(self, kind: str, name: str) -> YamlDocument | None:
        for document in self.documents:
            if document.get("kind") != kind:
                continue
            if document.get("metadata", {}).get("name") == name:
                return document
        return None

    def require(self, kind: str, name: str) -> YamlDocument:
        document = self.find(kind, name)
        if document is None:
            fail(f"{self.release}: missing {kind}/{name}")
        return document


@dataclass(frozen=True)
class Role:
    key: str
    values_file: Path
    workload_kind: str
    service_ports: frozenset[int]
    network_policy_ports: frozenset[int]
    service_local: bool


@dataclass(frozen=True)
class Environment:
    key: str
    suffix: str
    values: tuple[Path, ...]
    storage_class: str
    e2e_enabled: bool


@dataclass(frozen=True)
class Release:
    role: Role
    environment: Environment
    manifests: Manifests

    @property
    def name(self) -> str:
        return self.manifests.release


@dataclass(frozen=True)
class VectorConfig:
    text: str
    document: YamlDocument


PRODUCTION = Environment(
    key="production",
    suffix="",
    values=(),
    storage_class="ssd-gp1x1",
    e2e_enabled=False,
)
KIND = Environment(
    key="kind",
    suffix="-kind",
    values=(VECTOR_CHART / "values-kind.yaml",),
    storage_class="standard",
    e2e_enabled=True,
)
ENVIRONMENTS = (PRODUCTION, KIND)

AGENT = Role(
    key="agent",
    values_file=VECTOR_CHART / "values-agent.yaml",
    workload_kind="DaemonSet",
    service_ports=frozenset({4317, 4318, 9090}),
    network_policy_ports=frozenset({4317, 4318, 9090}),
    service_local=True,
)
AGGREGATOR = Role(
    key="aggregator",
    values_file=VECTOR_CHART / "values-aggregator.yaml",
    workload_kind="StatefulSet",
    service_ports=frozenset({4317, 4318, 4328, 6000, 9090}),
    network_policy_ports=frozenset({4317, 4318, 4328, 6000, 9090}),
    service_local=False,
)
ROLES = (AGENT, AGGREGATOR)


def prepare_chart(workdir: Path) -> Path:
    """Copy the chart and vendor its dependencies outside the checkout."""
    assert HELM is not None
    chart = workdir / "vector"
    shutil.copytree(
        VECTOR_CHART,
        chart,
        ignore=shutil.ignore_patterns("charts"),
    )
    run([HELM, "dependency", "build"], cwd=chart)
    return chart


def render_release(chart: Path, role: Role, environment: Environment) -> Release:
    assert HELM is not None
    name = f"vector-{role.key}{environment.suffix}"
    command = [HELM, "template", name, str(chart), "--namespace", NAMESPACE]
    for value_file in (role.values_file, *environment.values):
        command.extend(["-f", str(value_file)])
    command.extend(["--api-versions", PROMETHEUS_API_VERSION])

    documents = load_yaml_documents(run(command))
    return Release(role, environment, Manifests(name, documents))


def read_vector_config(manifests: Manifests, config_map_name: str) -> VectorConfig:
    config_map = manifests.require("ConfigMap", config_map_name)
    text = config_map["data"][CONFIG_MAP_KEY]
    documents = load_yaml_documents(text)
    require_equal(
        len(documents),
        1,
        f"ConfigMap/{config_map_name}: {CONFIG_MAP_KEY} documents",
    )
    return VectorConfig(text=text, document=documents[0])


def validate_vector_config(config: VectorConfig, workdir: Path, name: str) -> None:
    assert VECTOR is not None
    config_path = workdir / f"{name}.yaml"
    config_path.write_text(config.text, encoding="utf-8")
    run(
        [
            VECTOR,
            "validate",
            "--no-environment",
            "--deny-warnings",
            str(config_path),
        ]
    )


# ---------------------------------------------------------------------------
# Kubernetes resource helpers
# ---------------------------------------------------------------------------


def pod_spec(workload: YamlDocument) -> YamlDocument:
    return workload["spec"]["template"]["spec"]


def first_container(workload: YamlDocument, label: str) -> YamlDocument:
    containers = pod_spec(workload).get("containers", [])
    require(len(containers) == 1, f"{label}: expected exactly one container")
    return containers[0]


def network_policy_ports(policy: YamlDocument) -> set[int]:
    return {
        port.get("port")
        for rule in policy["spec"].get("ingress", [])
        for port in rule.get("ports", [])
    }


def has_e2e_peer(policy: YamlDocument) -> bool:
    return any(
        peer.get("podSelector", {})
        .get("matchLabels", {})
        .get("app.kubernetes.io/name")
        == "vector-e2e"
        for rule in policy["spec"].get("ingress", [])
        for peer in rule.get("from", [])
    )


# ---------------------------------------------------------------------------
# Resource contracts
# ---------------------------------------------------------------------------


def check_container_security(container: YamlDocument, label: str) -> None:
    security = container.get("securityContext", {})
    require_equal(
        security.get("allowPrivilegeEscalation"),
        False,
        f"{label}: allowPrivilegeEscalation",
    )
    require_equal(
        security.get("readOnlyRootFilesystem"),
        True,
        f"{label}: readOnlyRootFilesystem",
    )
    require_contains(
        security.get("capabilities", {}).get("drop", []),
        "ALL",
        f"{label}: capabilities.drop",
    )


def check_pod_security(workload: YamlDocument, label: str) -> None:
    security = pod_spec(workload).get("securityContext", {})
    require_equal(
        security.get("seccompProfile", {}).get("type"),
        "RuntimeDefault",
        f"{label}: seccomp profile",
    )


def check_service(release: Release) -> None:
    role = release.role
    service = release.manifests.require("Service", release.name)
    expected_policy = "Local" if role.service_local else None
    require_equal(
        service["spec"].get("internalTrafficPolicy"),
        expected_policy,
        f"Service/{release.name}: internalTrafficPolicy",
    )

    actual_ports = {port.get("port") for port in service["spec"].get("ports", [])}
    require(
        role.service_ports <= actual_ports,
        f"Service/{release.name}: expected ports {sorted(role.service_ports)}, "
        f"got {sorted(actual_ports)}",
    )


def check_network_policy(release: Release) -> None:
    policy = release.manifests.require("NetworkPolicy", release.name)
    actual_ports = network_policy_ports(policy)
    require(
        release.role.network_policy_ports <= actual_ports,
        f"NetworkPolicy/{release.name}: expected ports "
        f"{sorted(release.role.network_policy_ports)}, got {sorted(actual_ports)}",
    )
    require_equal(
        has_e2e_peer(policy),
        release.environment.e2e_enabled,
        f"NetworkPolicy/{release.name}: e2e probe peer",
    )


def check_pod_monitor(release: Release) -> None:
    monitor = release.manifests.require("PodMonitor", release.name)
    require_equal(
        monitor["spec"].get("jobLabel"),
        "app.kubernetes.io/instance",
        f"PodMonitor/{release.name}: jobLabel",
    )
    endpoints = monitor["spec"].get("podMetricsEndpoints", [])
    require(len(endpoints) == 1, f"PodMonitor/{release.name}: expected one endpoint")
    require_equal(
        endpoints[0].get("port"),
        "prom-exporter",
        f"PodMonitor/{release.name}: port",
    )


def check_persistence(release: Release) -> None:
    workload = release.manifests.require(
        release.role.workload_kind,
        release.name,
    )
    claim_templates = workload["spec"].get("volumeClaimTemplates", [])
    require(
        len(claim_templates) == 1,
        f"{release.name}: expected one volumeClaimTemplate",
    )
    require_equal(
        claim_templates[0]["spec"].get("storageClassName"),
        release.environment.storage_class,
        f"{release.name}: storage class",
    )


def check_agent_workload(release: Release) -> None:
    workload = release.manifests.require(release.role.workload_kind, release.name)
    check_container_security(first_container(workload, release.name), release.name)
    check_pod_security(workload, release.name)


def check_aggregator_workload(release: Release) -> None:
    workload = release.manifests.require(release.role.workload_kind, release.name)
    check_container_security(first_container(workload, release.name), release.name)

    security = pod_spec(workload).get("securityContext", {})
    require_equal(
        security.get("runAsNonRoot"),
        True,
        f"{release.name}: runAsNonRoot",
    )
    require_equal(
        security.get("runAsUser"),
        1000,
        f"{release.name}: runAsUser",
    )
    require_equal(
        security.get("fsGroup"),
        1000,
        f"{release.name}: fsGroup",
    )
    check_pod_security(workload, release.name)


def check_common_contracts(release: Release) -> None:
    check_service(release)
    check_network_policy(release)
    check_pod_monitor(release)


def check_agent_contracts(release: Release) -> None:
    check_common_contracts(release)
    check_agent_workload(release)
    require(
        release.manifests.find("PrometheusRule", release.name) is None,
        f"{release.name}: PrometheusRule must be enabled only on the aggregator",
    )


def check_aggregator_contracts(release: Release) -> None:
    check_common_contracts(release)
    check_aggregator_workload(release)
    check_persistence(release)

    rule = release.manifests.find("PrometheusRule", release.name)
    if release.environment.key == PRODUCTION.key:
        require(rule is not None, f"{release.name}: missing PrometheusRule")
        groups = rule.get("spec", {}).get("groups", [])
        require(len(groups) == 1, f"{release.name}: PrometheusRule groups")
        require_equal(
            len(groups[0].get("rules", [])),
            10,
            f"{release.name}: Vector/Quickwit alert count",
        )
    else:
        require(rule is not None, f"{release.name}: missing PrometheusRule in kind")


# ---------------------------------------------------------------------------
# Vector configuration contracts
# ---------------------------------------------------------------------------


def nested(document: object, *keys: str) -> object:
    current = document
    for key in keys:
        if not isinstance(current, dict):
            return None
        current = current.get(key)
    return current


def sink_uri(config: YamlDocument, sink_name: str, *path: str) -> str:
    return str(nested(config, "sinks", sink_name, *path) or "")


def check_agent_config(config: YamlDocument) -> None:
    decoding = nested(config, "sources", "otel", "decoding")
    require_equal(
        nested(decoding, "codec"),
        "otlp",
        "agent OTel decoding codec",
    )
    signal_types = nested(decoding, "signal_types") or []
    for signal in ("logs", "traces"):
        require_contains(signal_types, signal, "agent OTel signal types")

    require_equal(
        nested(config, "expire_metrics_secs"),
        600,
        "agent internal metric expiry",
    )
    require_equal(
        nested(config, "sources", "kubernetes_logs", "glob_minimum_cooldown_ms"),
        10000,
        "agent Kubernetes log discovery cooldown",
    )
    require_equal(
        nested(config, "sinks", "aggregator", "inputs"),
        ["kubernetes_logs"],
        "agent aggregator sink inputs",
    )


def check_otlp_routing(config: YamlDocument) -> None:
    require_equal(
        nested(config, "sinks", "aggregator_otel_logs", "protocol"),
        "http",
        "agent OTel log sink protocol",
    )
    require(
        sink_uri(config, "aggregator_otel_logs", "uri").endswith(":4318/v1/logs"),
        "agent OTel log sink must target the aggregator OTLP logs endpoint",
    )
    require_equal(
        nested(config, "sinks", "aggregator_otel_traces", "protocol"),
        "http",
        "agent OTel trace sink protocol",
    )
    require(
        sink_uri(config, "aggregator_otel_traces", "uri").endswith(":4318/v1/traces"),
        "agent OTel trace sink must target the aggregator OTLP traces endpoint",
    )


def check_aggregator_config(config: YamlDocument) -> None:
    require_equal(
        nested(config, "sources", "otel", "decoding", "codec"),
        "otlp",
        "aggregator OTel decoding codec",
    )
    # OTLP preservation for logs hides .resources/.attributes from transforms.
    # Only traces stay in preserved OTLP form; logs are decoded natively.
    require_equal(
        nested(config, "sources", "otel", "decoding", "signal_types"),
        ["traces"],
        "aggregator generic OTel signal types must preserve only traces",
    )
    require_equal(
        nested(config, "sources", "traefik_otel", "type"),
        "opentelemetry",
        "aggregator dedicated Traefik OTLP source",
    )
    require_equal(
        nested(config, "sources", "traefik_otel", "http", "address"),
        "0.0.0.0:4328",
        "aggregator Traefik OTLP HTTP listener",
    )
    require(
        nested(config, "sources", "traefik_otel", "decoding") is None,
        "Traefik OTLP logs must use native decoding, not OTLP preservation",
    )
    require(
        sink_uri(config, "quickwit_k8s_logs", "uri").endswith(
            "/api/v1/vector-kubernetes_logs-v0_2/ingest"
        ),
        "Kubernetes logs must use the v0_2 Quickwit index",
    )
    require_equal(
        nested(config, "sinks", "quickwit_otel_logs", "protocol"),
        "http",
        "Quickwit OTel logs sink protocol",
    )
    require(
        sink_uri(config, "quickwit_otel_logs", "uri").endswith(
            "/api/v1/otlp/v1/logs"
        ),
        "OTel logs must use Quickwit's OTLP logs endpoint",
    )
    require(
        sink_uri(config, "quickwit_traefik_access_logs", "uri").endswith(
            "/api/v1/traefik-access_logs-v0_1/ingest"
        ),
        "Traefik access logs must use the managed Quickwit access-log index",
    )
    require_equal(
        nested(config, "sinks", "quickwit_traefik_access_logs", "retry_strategy", "type"),
        "custom",
        "Traefik access-log sink retry strategy",
    )
    require_contains(
        nested(config, "sinks", "quickwit_traefik_access_logs", "retry_strategy", "status_codes") or [],
        404,
        "Traefik access-log sink must retry 404 before the index exists",
    )
    require(
        nested(config, "sinks", "quickwit_traefik_access_logs", "request", "retry_attempts") is None,
        "durable access-log sink must keep unlimited retries",
    )
    require(
        bool(nested(config, "sinks", "quickwit_traefik_access_logs", "batch", "max_bytes")),
        "Traefik access-log sink must cap batch bytes",
    )
    require_equal(
        nested(config, "sinks", "quickwit_traefik_access_logs", "acknowledgements", "enabled"),
        True,
        "Traefik access-log sink acknowledgements",
    )
    require(
        nested(config, "transforms", "route_otel_logs") is None,
        "Traefik access logs must use their dedicated source, not a shared route",
    )
    require_equal(
        nested(config, "transforms", "normalize_traefik_access", "inputs"),
        ["traefik_otel.logs"],
        "Traefik access-log normalizer inputs",
    )
    require_equal(
        nested(config, "transforms", "normalize_traefik_access", "drop_on_error"),
        True,
        "Traefik access-log normalizer must drop errored events",
    )
    require_equal(
        nested(config, "transforms", "normalize_traefik_access", "drop_on_abort"),
        True,
        "Traefik access-log normalizer must drop aborted events",
    )
    require(
        bool(nested(config, "transforms", "normalize_traefik_access", "source")),
        "aggregator must define the Traefik access-log VRL normalizer",
    )
    require_equal(
        nested(config, "sinks", "quickwit_otel_logs", "inputs"),
        ["otel.logs"],
        "generic OTel logs must stay on the generic OTLP source",
    )
    require_equal(
        nested(config, "sinks", "quickwit_otel_traces", "protocol"),
        "http",
        "Quickwit OTel traces sink protocol",
    )
    require(
        sink_uri(config, "quickwit_otel_traces", "uri").endswith(
            "/api/v1/otlp/v1/traces"
        ),
        "OTel traces must use Quickwit's OTLP traces endpoint",
    )

    for sink_name in (
        "quickwit_k8s_logs",
        "quickwit_otel_logs",
        "quickwit_otel_traces",
        "quickwit_traefik_access_logs",
    ):
        require_equal(
            nested(config, "sinks", sink_name, "buffer", "type"),
            "disk",
            f"aggregator sink {sink_name} buffer type",
        )


# ---------------------------------------------------------------------------
# E2E probe contracts
# ---------------------------------------------------------------------------


def check_e2e_probe(agent_kind: Release, aggregator_kind: Release) -> None:
    job = agent_kind.manifests.require(
        "Job",
        f"e2e-{agent_kind.name}-otlp",
    )
    require_equal(
        len(pod_spec(job).get("initContainers", [])),
        2,
        "Vector e2e probe init containers",
    )
    require(
        aggregator_kind.manifests.find(
            "Job",
            f"e2e-{aggregator_kind.name}-otlp",
        )
        is None,
        "aggregator release must not render the OTLP probe",
    )


# ---------------------------------------------------------------------------
# Repository-level contracts
# ---------------------------------------------------------------------------


def collect_mapping_fields(fields: object, path: tuple[str, ...] = ()) -> tuple[list[str], list[dict[str, Any]]]:
    names: list[str] = []
    leaves: list[dict[str, Any]] = []
    assert isinstance(fields, list)
    for field in fields:
        assert isinstance(field, dict)
        name = field["name"]
        full_path = (*path, name)
        names.append(".".join(full_path))
        if field.get("type") == "object":
            child_names, child_leaves = collect_mapping_fields(field.get("field_mappings") or [], full_path)
            names.extend(child_names)
            leaves.extend(child_leaves)
        else:
            leaves.append(field)
    return names, leaves


def check_quickwit_values() -> None:
    values = load_yaml_file(REPO_ROOT / "quickwit" / "values.yaml")
    require_equal(len(values), 1, "quickwit/values.yaml must be one document")
    indexes = nested(values[0], "quickwit", "seed", "indexes") or []
    require_equal(len(indexes), 2, "Quickwit seed index count")
    require_equal(
        nested(values[0], "quickwit", "environment"),
        [{"name": "QW_DISABLE_TELEMETRY", "value": "1"}],
        "Quickwit environment must use the upstream list form",
    )
    by_id = {nested(index, "index_id"): index for index in indexes}
    require_equal(
        set(by_id),
        {"vector-kubernetes_logs-v0_2", "traefik-access_logs-v0_1"},
        "Quickwit seed index IDs",
    )
    require(
        "otel-" not in yaml.safe_dump(indexes),
        "Quickwit must not declare auto-created OTel indexes",
    )

    for index_id, index in by_id.items():
        require(
            bool(nested(index, "retention", "period")),
            f"Quickwit index {index_id} must define retention",
        )
        require_equal(
            nested(index, "doc_mapping", "timestamp_field"),
            "timestamp",
            f"Quickwit index {index_id} timestamp field",
        )

    access = by_id["traefik-access_logs-v0_1"]
    mapping = nested(access, "doc_mapping")
    require_equal(nested(mapping, "mode"), "strict", "access index mapping mode")
    all_names, leaves = collect_mapping_fields(mapping.get("field_mappings") or [])
    require(
        all("." not in field["name"] for field in leaves),
        "access index leaves must be declared through nested objects, not literal dotted names",
    )
    required_leaves = {
        "http.request.method",
        "http.request.method_original",
        "http.request.body.size",
        "http.response.status_code",
        "http.response.body.size",
        "http.server.request.duration",
        "server.address",
        "server.port",
        "client.address",
        "url.path",
        "url.query",
        "url.scheme",
        "user_agent.original",
        "network.protocol.version",
        "tls.protocol.version",
        "traefik.entrypoint",
        "traefik.router",
        "traefik.service",
        "traefik.origin_status_code",
        "traefik.retry_attempts",
        "service.name",
        "k8s.namespace.name",
        "k8s.pod.name",
        "trace_id",
        "span_id",
    }
    require(
        required_leaves <= set(all_names),
        f"access index mapping is missing leaves: {sorted(required_leaves - set(all_names))}",
    )
    require(
        any(field.get("name") == "original" and field.get("type") == "text" for field in leaves),
        "user_agent.original must be a text field",
    )
    require(
        not any(field.get("type") == "json" for field in leaves),
        "typed access-log fields must use object mappings, not opaque JSON fields",
    )
    duration = next(
        field for field in leaves if field.get("name") == "duration"
    )
    require_equal(duration.get("type"), "f64", "http.server.request.duration type")
    require_equal(duration.get("fast"), True, "http.server.request.duration fast field")

    for field in leaves:
        if field.get("indexed") is not False:
            continue
        require(
            not {"tokenizer", "record", "fieldnorms"} & field.keys(),
            "Quickwit field "
            f"{field.get('name')!r} sets tokenizer/record/fieldnorms "
            "while indexed is false",
        )


def check_quickwit_bootstrap_job(workdir: Path) -> None:
    assert HELM is not None
    chart = workdir / "quickwit"
    shutil.copytree(
        QUICKWIT_CHART,
        chart,
        ignore=shutil.ignore_patterns("charts"),
    )
    run([HELM, "dependency", "build"], cwd=chart)
    output = run(
        [HELM, "template", "quickwit", str(chart), "--namespace", "quickwit-prod"]
    )
    manifests = Manifests("quickwit", load_yaml_documents(output))
    manifests.require(
        "Job",
        "quickwit-index-vector-kubernetes-logs-v0-2",
    )
    manifests.require(
        "Job",
        "quickwit-index-traefik-access-logs-v0-1",
    )
    config_map = manifests.require("ConfigMap", "quickwit-bootstrap")
    for key in (
        "vector-kubernetes_logs-v0_2.yaml",
        "traefik-access_logs-v0_1.yaml",
    ):
        require(
            key in config_map["data"],
            "Quickwit bootstrap ConfigMap must key the index config by index ID",
        )


def check_app_projects() -> None:
    assert HELM is not None
    output = run(
        [
            HELM,
            "template",
            "apps",
            str(REPO_ROOT / "apps"),
            "--namespace",
            "argocd",
        ]
    )
    projects = Manifests("apps", load_yaml_documents(output))
    for name in ("vector-agent", "vector-aggregator"):
        project = projects.require("AppProject", name)
        whitelist = project["spec"].get("namespaceResourceWhitelist", [])
        require(
            any(item.get("kind") == "NetworkPolicy" for item in whitelist),
            f"AppProject/{name} must allow NetworkPolicy",
        )
    aggregator = projects.require("AppProject", "vector-aggregator")
    aggregator_whitelist = aggregator["spec"].get("namespaceResourceWhitelist", [])
    require(
        any(
            item.get("group") == "monitoring.coreos.com"
            and item.get("kind") == "PrometheusRule"
            for item in aggregator_whitelist
        ),
        "AppProject/vector-aggregator must allow PrometheusRule",
    )
    e2e_values = load_yaml_file(REPO_ROOT / "hack" / "e2e" / "apps.yaml")
    e2e_vector = nested(e2e_values[0], "apps", "vector-aggregator", "resources") or []
    require(
        any(
            item.get("kind") == "PrometheusRule"
            and item.get("namespace") == "vector"
            and item.get("name") == "vector-aggregator"
            for item in e2e_vector
        ),
        "Vector aggregator e2e resource assertions must include its PrometheusRule",
    )


def check_grafana_datasources() -> None:
    datasources = (
        REPO_ROOT / "grafana" / "templates" / "configmap.datasources.yaml"
    ).read_text(encoding="utf-8")
    require(
        "vector-kubernetes_logs-v0_2" in datasources,
        "Grafana logs datasource must use the v0_2 index",
    )
    require(
        "quickwit-traces" in datasources,
        "Grafana traces datasource is missing",
    )
    require(
        "traefik-access_logs-v0_1" in datasources,
        "Grafana access-log datasource must use the v0_1 index",
    )
    require(
        "quickwit-traefik-access" in datasources,
        "Grafana access-log datasource is missing",
    )
    values = load_yaml_file(REPO_ROOT / "grafana" / "values.yaml")
    org_id = nested(
        values[0],
        "grafana",
        "grafana.ini",
        "users",
        "auto_assign_org_id",
    )
    require(
        org_id is not None,
        "grafana.ini.users.auto_assign_org_id must be set",
    )
    # The datasource org must come from the same values key the Grafana ini
    # uses, so production (org 2) and the kind e2e (org 1) cannot drift:
    # provisioning into a missing org aborts Grafana startup.
    require(
        'index .Values.grafana "grafana.ini" "users" "auto_assign_org_id"'
        in datasources,
        "datasource org must follow grafana.ini.users.auto_assign_org_id",
    )
    require_equal(
        datasources.count("orgId: {{ $orgId }}"),
        3,
        "Grafana datasources provisioned into the user org",
    )


def vector_vrl(event: dict[str, Any], source: str, workdir: Path, name: str) -> dict[str, Any]:
    assert VECTOR is not None
    source_path = workdir / f"{name}.vrl"
    event_path = workdir / f"{name}.json"
    source_path.write_text(source, encoding="utf-8")
    event_path.write_text(json.dumps(event) + "\n", encoding="utf-8")
    output = run([VECTOR, "vrl", "-o", "-i", str(event_path), "-p", str(source_path)])
    parsed = json.loads(output)
    require(isinstance(parsed, dict), f"{name}: normalized event must be an object")
    return parsed


def check_traefik_normalization(config: YamlDocument, workdir: Path) -> None:
    source = nested(config, "transforms", "normalize_traefik_access", "source")
    require(isinstance(source, str) and source, "Traefik normalizer VRL source is missing")
    fixture = json.loads(
        (REPO_ROOT / "hack" / "ci" / "testdata" / "traefik-access-otel-event.json").read_text(
            encoding="utf-8"
        )
    )

    normalized = vector_vrl(fixture, source, workdir, "traefik-access")
    for envelope_key in (
        "attributes",
        "resources",
        "message",
        "observed_timestamp",
        "severity_text",
        "source_type",
    ):
        require(
            envelope_key not in normalized,
            f"normalized access log must drop the OTLP envelope field {envelope_key!r}",
        )
    require_equal(normalized["timestamp"], fixture["timestamp"], "normalized timestamp")
    require_equal(nested(normalized, "service", "name"), "traefik-access", "service.name")
    require_equal(nested(normalized, "k8s", "namespace", "name"), "traefik", "k8s.namespace.name")
    require_equal(
        nested(normalized, "k8s", "pod", "name"),
        "traefik-6f8c9d7b5-abcde",
        "k8s.pod.name",
    )
    require_equal(
        nested(normalized, "http", "request", "method"), "GET", "http.request.method"
    )
    require(
        nested(normalized, "http", "request", "method_original") is None,
        "canonical methods must not emit http.request.method_original",
    )
    require_equal(
        nested(normalized, "http", "response", "status_code"),
        200,
        "http.response.status_code",
    )
    require_equal(
        nested(normalized, "traefik", "origin_status_code"),
        200,
        "traefik.origin_status_code",
    )
    require_equal(
        nested(normalized, "http", "server", "request", "duration"),
        0.01234,
        "http.server.request.duration",
    )
    require_equal(nested(normalized, "url", "path"), "/d/uid", "url.path")
    require_equal(
        nested(normalized, "url", "query"),
        "from=now-6h&token=REDACTED&view=full",
        "url.query redaction",
    )
    require_equal(nested(normalized, "url", "scheme"), "https", "url.scheme")
    require_equal(
        nested(normalized, "server", "address"), "grafana.infra.rwx.im", "server.address"
    )
    require_equal(nested(normalized, "server", "port"), 443, "server.port")
    require_equal(nested(normalized, "client", "address"), "203.0.113.10", "client.address")
    require_equal(nested(normalized, "network", "protocol", "version"), "2", "protocol")
    require_equal(nested(normalized, "tls", "protocol", "version"), "1.3", "TLS version")
    require_equal(
        nested(normalized, "user_agent", "original"), "Mozilla/5.0 test", "user_agent.original"
    )
    require_equal(
        nested(normalized, "traefik", "router"), "grafana@kubernetescrd", "traefik.router"
    )
    require_equal(nested(normalized, "traefik", "entrypoint"), "websecure", "traefik.entrypoint")
    require_equal(nested(normalized, "trace_id"), fixture["trace_id"], "trace_id")
    require_equal(nested(normalized, "span_id"), fixture["span_id"], "span_id")

    # Optional fields and non-canonical input: IPv6 peer, unknown method,
    # query-less path, missing TLS/trace/User-Agent/Kubernetes metadata.
    edge = json.loads(json.dumps(fixture))
    edge["attributes"]["RequestMethod"] = "acl"
    edge["attributes"]["ClientAddr"] = "[2001:db8::1]:443"
    edge["attributes"]["RequestPath"] = "/health"
    edge["attributes"]["RequestProtocol"] = "HTTP/1.1"
    edge["attributes"]["OriginStatus"] = 0
    edge["attributes"]["RequestPort"] = "-"
    for key in (
        "TLSVersion",
        "request_User-Agent",
        "trace_id",
        "span_id",
        "RouterName",
        "ServiceName",
        "RequestHost",
    ):
        del edge["attributes"][key]
    for key in ("trace_id", "span_id"):
        del edge[key]
    del edge["resources"]["k8s.namespace.name"]
    del edge["resources"]["k8s.pod.name"]

    edge_out = vector_vrl(edge, source, workdir, "traefik-access-edge")
    require_equal(
        nested(edge_out, "http", "request", "method"), "_OTHER", "unknown method normalization"
    )
    require_equal(
        nested(edge_out, "http", "request", "method_original"), "acl", "original method"
    )
    require_equal(nested(edge_out, "client", "address"), "2001:db8::1", "IPv6 client address")
    require_equal(nested(edge_out, "url", "path"), "/health", "query-less path")
    require(nested(edge_out, "url", "query") is None, "absent query must be omitted")
    require_equal(nested(edge_out, "network", "protocol", "version"), "1.1", "protocol version")
    require_equal(
        nested(edge_out, "server", "port"),
        443,
        "scheme default port when RequestPort is '-'",
    )
    for path in (
        ("tls", "protocol", "version"),
        ("user_agent", "original"),
        ("k8s", "namespace", "name"),
        ("k8s", "pod", "name"),
        ("traefik", "origin_status_code"),
        ("traefik", "router"),
        ("traefik", "service"),
        ("server", "address"),
        ("trace_id",),
        ("span_id",),
    ):
        require(
            nested(edge_out, *path) is None,
            f"optional field {'.'.join(path)} must be omitted when absent",
        )

    # Query redaction normalizes key case, percent-encoding, bracket suffixes,
    # and semicolon separators. Lowercase known methods are not canonical OTel
    # values and become _OTHER.
    redaction = json.loads(json.dumps(fixture))
    redaction["attributes"]["RequestMethod"] = "get"
    redaction["attributes"]["RequestPath"] = (
        "/p?Token=SECRET1&%74oken=SECRET2&foo=1;api-key=SECRET3"
        "&token[]=SECRET4&view=full&refresh_token=SECRET5"
    )
    redaction_out = vector_vrl(redaction, source, workdir, "traefik-access-redaction")
    require_equal(
        nested(redaction_out, "http", "request", "method"), "_OTHER", "lowercase method"
    )
    require_equal(
        nested(redaction_out, "http", "request", "method_original"), "get", "lowercase original"
    )
    require_equal(
        nested(redaction_out, "url", "query"),
        "Token=REDACTED&%74oken=REDACTED&foo=1&api-key=REDACTED"
        "&token[]=REDACTED&view=full&refresh_token=REDACTED",
        "adversarial query redaction",
    )
    require(
        "SECRET" not in json.dumps(redaction_out),
        "redaction secrets must not survive in normalized output",
    )

    # Every emitted nested key must exist in the managed Quickwit mapping.
    quickwit_values = load_yaml_file(QUICKWIT_CHART / "values.yaml")
    indexes = nested(quickwit_values[0], "quickwit", "seed", "indexes") or []
    access_index = next(
        index for index in indexes if nested(index, "index_id") == "traefik-access_logs-v0_1"
    )
    mapping_names, _ = collect_mapping_fields(
        nested(access_index, "doc_mapping", "field_mappings") or []
    )

    def flatten_keys(value: object, prefix: tuple[str, ...] = ()) -> set[str]:
        keys: set[str] = set()
        assert isinstance(value, dict)
        for key, child in value.items():
            path = (*prefix, key)
            if isinstance(child, dict):
                keys |= flatten_keys(child, path)
            else:
                keys.add(".".join(path))
        return keys

    for label, output in (("base", normalized), ("edge", edge_out), ("redaction", redaction_out)):
        emitted = flatten_keys(output)
        unmapped = emitted - set(mapping_names)
        require(not unmapped, f"{label} normalized output has unmapped fields: {sorted(unmapped)}")


def check_traefik_topology_tests(config: VectorConfig, workdir: Path) -> None:
    assert VECTOR is not None
    fixture = json.loads(
        (REPO_ROOT / "hack" / "ci" / "testdata" / "traefik-access-otel-event.json").read_text(
            encoding="utf-8"
        )
    )
    missing_method = {
        key: value for key, value in fixture["attributes"].items() if key != "RequestMethod"
    }
    tests = {
        "tests": [
            {
                "name": "canonical access event normalizes through the remap topology",
                "inputs": [
                    {
                        "insert_at": "normalize_traefik_access",
                        "type": "log",
                        "log_fields": fixture,
                    }
                ],
                "outputs": [
                    {
                        "extract_from": "normalize_traefik_access",
                        "conditions": [
                            {
                                "type": "vrl",
                                "source": (
                                    'assert_eq!(.http.request.method, "GET")\n'
                                    'assert_eq!(.url.query, "from=now-6h&token=REDACTED&view=full")\n'
                                    "assert!(exists(.http.server.request.duration))"
                                ),
                            }
                        ],
                    }
                ],
            },
            {
                "name": "missing required attribute aborts and drops the event",
                "inputs": [
                    {
                        "insert_at": "normalize_traefik_access",
                        "type": "log",
                        "log_fields": {**fixture, "attributes": missing_method},
                    }
                ],
                "no_outputs_from": ["normalize_traefik_access"],
            },
            {
                "name": "runtime conversion error drops the event",
                "inputs": [
                    {
                        "insert_at": "normalize_traefik_access",
                        "type": "log",
                        "log_fields": {
                            **fixture,
                            "attributes": {
                                **fixture["attributes"],
                                "Duration": "not-a-number",
                            },
                        },
                    }
                ],
                "no_outputs_from": ["normalize_traefik_access"],
            },
        ]
    }
    config_path = workdir / "aggregator-topology.yaml"
    config_path.write_text(config.text, encoding="utf-8")
    tests_path = workdir / "aggregator-topology-tests.yaml"
    tests_path.write_text(yaml.safe_dump(tests, sort_keys=False), encoding="utf-8")
    run([VECTOR, "test", str(config_path), str(tests_path)])


def check_buffer_headroom(config: YamlDocument) -> None:
    values = load_yaml_file(VECTOR_CHART / "values-aggregator.yaml")
    persistence = nested(values[0], "vector", "persistence", "size")
    require(isinstance(persistence, str) and persistence.endswith("Gi"), "aggregator PVC size")
    pvc_gib = int(persistence.removesuffix("Gi"))
    total_bytes = 0
    for sink_name, sink in (nested(config, "sinks") or {}).items():
        buffer = sink.get("buffer") if isinstance(sink, dict) else None
        if isinstance(buffer, dict) and buffer.get("type") == "disk":
            total_bytes += int(buffer.get("max_size") or 0)
    total_gib = total_bytes / (1024**3)
    require(
        pvc_gib - total_gib >= 4,
        f"aggregator PVC must keep 4 GiB headroom: {pvc_gib} GiB PVC vs {total_gib} GiB disk buffers",
    )


def check_traefik_values() -> None:
    values = load_yaml_file(REPO_ROOT / "traefik" / "values.yaml")
    access_log = nested(values[0], "traefik", "accessLog")
    require_equal(nested(access_log, "enabled"), True, "Traefik accessLog.enabled")
    require(
        not nested(access_log, "dualOutput"),
        "Traefik access logs must not dual-output to stdout",
    )
    require_equal(
        nested(access_log, "otlp", "enabled"), True, "Traefik OTLP access-log exporter"
    )
    require_equal(
        nested(access_log, "otlp", "http", "enabled"),
        True,
        "Traefik OTLP HTTP transport",
    )
    require_equal(
        nested(access_log, "otlp", "serviceName"),
        "traefik-access",
        "Traefik OTLP access-log service name",
    )
    require(
        str(nested(access_log, "otlp", "http", "endpoint") or "").endswith(":4328/v1/logs"),
        "Traefik access logs must target the dedicated Vector listener",
    )
    require_equal(nested(access_log, "fields", "defaultMode"), "drop", "field allowlist mode")
    require_equal(
        nested(access_log, "fields", "headers", "defaultMode"),
        "drop",
        "header allowlist mode",
    )
    require_equal(
        nested(access_log, "fields", "headers", "names", "User-Agent"),
        "keep",
        "User-Agent header mode",
    )
    require_equal(
        nested(access_log, "fields", "queryParameters", "defaultMode"),
        "keep",
        "query parameter mode",
    )
    kept_fields = nested(access_log, "fields", "names") or {}
    for field in (
        "ClientAddr",
        "RequestMethod",
        "RequestHost",
        "RequestPort",
        "RequestPath",
        "RequestProtocol",
        "RequestScheme",
        "RequestContentSize",
        "DownstreamContentSize",
        "DownstreamStatus",
        "OriginStatus",
        "Duration",
        "RetryAttempts",
        "TLSVersion",
        "RouterName",
        "ServiceName",
        "entryPointName",
        "trace_id",
        "span_id",
    ):
        require_equal(kept_fields.get(field), "keep", f"Traefik access-log field {field}")

    metrics = nested(values[0], "traefik", "metrics", "prometheus")
    require_equal(nested(metrics, "addRoutersLabels"), True, "Traefik router labels")
    require(
        isinstance(nested(metrics, "buckets"), str) and "1," in nested(metrics, "buckets"),
        "Traefik explicit latency buckets",
    )
    alerts = {
        rule.get("alert")
        for rule in (nested(metrics, "prometheusRule", "rules") or [])
        if isinstance(rule, dict)
    }
    require(
        {"TraefikDown", "TraefikHigh5xxRate", "TraefikHighLatencyP95"} <= alerts,
        "Traefik must define down, error-rate, and latency alerts",
    )


# ---------------------------------------------------------------------------
# Orchestration
# ---------------------------------------------------------------------------


ROLE_CHECKS = {
    AGENT.key: check_agent_contracts,
    AGGREGATOR.key: check_aggregator_contracts,
}


def render_releases(chart: Path) -> dict[tuple[str, str], Release]:
    return {
        (role.key, environment.key): render_release(chart, role, environment)
        for role in ROLES
        for environment in ENVIRONMENTS
    }


def check_release_contracts(releases: dict[tuple[str, str], Release]) -> None:
    for role in ROLES:
        checker = ROLE_CHECKS.get(role.key)
        if checker is None:
            fail(f"no contract checker for role {role.key}")
        for environment in ENVIRONMENTS:
            checker(releases[(role.key, environment.key)])


def main() -> int:
    if HELM is None or VECTOR is None:
        print("error: helm and vector are required", file=sys.stderr)
        return 2

    with tempfile.TemporaryDirectory(prefix="vector-config-") as temp:
        workdir = Path(temp)
        chart = prepare_chart(workdir)
        releases = render_releases(chart)

        check_release_contracts(releases)

        agent_prod = releases[(AGENT.key, PRODUCTION.key)]
        aggregator_prod = releases[(AGGREGATOR.key, PRODUCTION.key)]
        agent_kind = releases[(AGENT.key, KIND.key)]
        aggregator_kind = releases[(AGGREGATOR.key, KIND.key)]

        agent_config = read_vector_config(agent_prod.manifests, agent_prod.name)
        aggregator_config = read_vector_config(
            aggregator_prod.manifests,
            aggregator_prod.name,
        )
        validate_vector_config(agent_config, workdir, "agent-validate")
        validate_vector_config(aggregator_config, workdir, "aggregator-validate")
        check_agent_config(agent_config.document)
        check_otlp_routing(agent_config.document)
        check_aggregator_config(aggregator_config.document)
        check_traefik_normalization(aggregator_config.document, workdir)
        check_traefik_topology_tests(aggregator_config, workdir)
        check_buffer_headroom(aggregator_config.document)
        check_traefik_values()

        check_e2e_probe(agent_kind, aggregator_kind)
        check_app_projects()
        check_quickwit_values()
        check_quickwit_bootstrap_job(workdir)
        check_grafana_datasources()

    print("Vector config contracts: OK")
    return 0


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except AssertionError as error:
        print(f"Vector config contracts: FAILED: {error}", file=sys.stderr)
        raise SystemExit(1)
