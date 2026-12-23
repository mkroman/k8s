#!/usr/bin/env python3
"""Validate Vector configuration contracts that are easy to regress.

The script renders the Vector chart for each role and environment, validates
the resulting Vector configuration with the pinned CLI, and checks the wiring
that the e2e health check cannot see.

Run from the repository root:

    python3 hack/ci/test-vector-config.py

Requires: helm, vector, PyYAML. Helm repositories must already be registered;
CI reads them from astrarium.toml.
"""

from __future__ import annotations

import ipaddress
import json
import os
import re
import shutil
import socket
import struct
import subprocess
import sys
import tempfile
import time
import urllib.request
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
PORT_NAME_PATTERN = re.compile(r"^[a-z0-9]([-a-z0-9]*[a-z0-9])?$")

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
    for port in container.get("ports", []):
        name = port.get("name")
        require(
            isinstance(name, str)
            and 1 <= len(name) <= 15
            and PORT_NAME_PATTERN.match(name) is not None,
            f"{label}: invalid container port name {name!r}",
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
    if release.role.key == AGGREGATOR.key:
        port_rules = [
            rule
            for rule in policy["spec"].get("ingress", [])
            if any(port.get("port") == 4328 for port in rule.get("ports", []))
        ]
        require_equal(
            len(port_rules),
            1,
            f"NetworkPolicy/{release.name}: exactly one 4328 ingress rule",
        )
        require_equal(
            port_rules[0].get("from"),
            [
                {
                    "namespaceSelector": {
                        "matchLabels": {"kubernetes.io/metadata.name": "traefik"}
                    },
                    "podSelector": {
                        "matchLabels": {"app.kubernetes.io/name": "traefik"}
                    },
                }
            ],
            f"NetworkPolicy/{release.name}: 4328 must admit only Traefik pods",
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
    require(rule is not None, f"{release.name}: missing PrometheusRule")
    groups = rule.get("spec", {}).get("groups", [])
    require(len(groups) == 1, f"{release.name}: PrometheusRule groups")
    rules = groups[0].get("rules", [])
    require_equal(
        len(rules),
        11,
        f"{release.name}: Vector/Quickwit alert count",
    )
    by_name = {
        item.get("alert"): item for item in rules if isinstance(item, dict)
    }
    require(
        {
            "VectorTargetDown",
            "VectorComponentErrors",
            "VectorEventsDiscarded",
            "TraefikAccessLogNormalizationDiscarded",
            "TraefikAccessLogIngressRejected",
            "VectorBufferNearFull",
            "VectorBufferCritical",
            "TraefikAccessLogPipelineStalled",
            "QuickwitAccessLogIndexErrors",
            "QuickwitAccessLogIndexStalled",
            "QuickwitDown",
        }
        <= set(by_name),
        f"{release.name}: expected alert rule names",
    )
    require(
        'component_id="traefik_otel"' in str(by_name["TraefikAccessLogIngressRejected"].get("expr"))
        and 'error_type="request_failed"' in str(by_name["TraefikAccessLogIngressRejected"].get("expr")),
        f"{release.name}: OTLP ingress rejection alert must match traefik_otel request failures",
    )
    require(
        'docs_processed_status!="valid"'
        in str(by_name["QuickwitAccessLogIndexErrors"].get("expr")),
        f"{release.name}: Quickwit index error alert must match every non-valid status",
    )
    for alert_name in (
        "VectorEventsDiscarded",
        "TraefikAccessLogNormalizationDiscarded",
        "TraefikAccessLogIngressRejected",
        "QuickwitAccessLogIndexErrors",
    ):
        require_equal(
            str(by_name[alert_name].get("for")),
            "1m",
            f"{release.name}: {alert_name} hold duration",
        )
    # Vector omits labeled error/discard counter series until the first event,
    # so these alerts must also match a series that first appears in the
    # 5-minute window instead of relying on increase() alone.
    for alert_name in (
        "VectorEventsDiscarded",
        "TraefikAccessLogNormalizationDiscarded",
        "TraefikAccessLogIngressRejected",
    ):
        expr = str(by_name[alert_name].get("expr"))
        require(
            "unless" in expr and "offset 5m" in expr,
            f"{release.name}: {alert_name} must also match newly appearing series",
        )
    for alert_name in ("TraefikAccessLogPipelineStalled", "QuickwitAccessLogIndexStalled"):
        require_equal(
            str(by_name[alert_name].get("for")),
            "8m",
            f"{release.name}: {alert_name} hold duration",
        )
        require(
            "[2m]" in str(by_name[alert_name].get("expr")),
            f"{release.name}: {alert_name} should use the 2m rate window",
        )
    require_equal(
        str(by_name["VectorComponentErrors"].get("for")),
        "10m",
        f"{release.name}: VectorComponentErrors hold duration",
    )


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
        30000,
        "agent Kubernetes log discovery cooldown",
    )
    require_equal(
        nested(config, "sinks", "aggregator", "inputs"),
        ["kubernetes_logs"],
        "agent aggregator sink inputs",
    )
    require(
        str(nested(config, "sinks", "aggregator", "address") or "").startswith(
            "http://"
        ),
        "agent aggregator vector sink must use an explicit http:// scheme",
    )


def check_otlp_routing(config: YamlDocument) -> None:
    require_equal(
        nested(config, "sinks", "aggregator_otel_logs", "protocol"),
        "http",
        "agent OTel log sink protocol",
    )
    require_equal(
        nested(config, "sinks", "aggregator_otel_logs", "acknowledgements", "enabled"),
        True,
        "agent OTel log sink acknowledgements",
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
    require_equal(
        nested(config, "sinks", "aggregator_otel_traces", "acknowledgements", "enabled"),
        True,
        "agent OTel trace sink acknowledgements",
    )
    require(
        sink_uri(config, "aggregator_otel_traces", "uri").endswith(":4318/v1/traces"),
        "agent OTel trace sink must target the aggregator OTLP traces endpoint",
    )


def check_aggregator_config(config: YamlDocument) -> None:
    require_equal(
        nested(config, "expire_metrics_secs"),
        600,
        "aggregator internal metric expiry",
    )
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
    require_equal(
        nested(config, "sources", "traefik_otel", "grpc", "address"),
        "127.0.0.1:4327",
        "unused Traefik OTLP gRPC listener must stay on pod loopback",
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
    require_equal(
        nested(config, "sinks", "quickwit_otel_logs", "acknowledgements", "enabled"),
        True,
        "Quickwit OTel logs sink acknowledgements",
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
    retry_codes = set(
        nested(
            config,
            "sinks",
            "quickwit_traefik_access_logs",
            "retry_strategy",
            "status_codes",
        )
        or []
    )
    require_equal(
        retry_codes,
        {404, 408, 429} | set(range(500, 600)),
        "Traefik access-log sink retry status codes",
    )
    require(
        nested(config, "sinks", "quickwit_traefik_access_logs", "request", "retry_attempts") is None,
        "durable access-log sink must keep unlimited retries",
    )
    require_equal(
        nested(config, "sinks", "quickwit_k8s_logs", "batch", "max_bytes"),
        4194304,
        "Kubernetes log sink batch byte cap",
    )
    require_equal(
        nested(config, "sinks", "quickwit_k8s_logs", "batch", "max_events"),
        1000,
        "Kubernetes log sink batch event cap",
    )
    require_equal(
        nested(config, "sinks", "quickwit_traefik_access_logs", "batch", "max_bytes"),
        4194304,
        "Traefik access-log sink batch byte cap",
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
    require_equal(
        nested(config, "sinks", "quickwit_otel_traces", "acknowledgements", "enabled"),
        True,
        "Quickwit OTel traces sink acknowledgements",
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


def collect_mapping_fields(
    fields: object, path: tuple[str, ...] = ()
) -> tuple[list[str], dict[str, dict[str, Any]]]:
    names: list[str] = []
    leaves: dict[str, dict[str, Any]] = {}
    assert isinstance(fields, list)
    for field in fields:
        assert isinstance(field, dict)
        name = field["name"]
        full_path = (*path, name)
        names.append(".".join(full_path))
        if field.get("type") == "object":
            child_names, child_leaves = collect_mapping_fields(
                field.get("field_mappings") or [], full_path
            )
            names.extend(child_names)
            leaves.update(child_leaves)
        else:
            leaves[".".join(full_path)] = field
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
    require_equal(
        nested(values[0], "quickwit", "image", "repository"),
        "quickwit/quickwit",
        "Quickwit image repository must stay explicit for Renovate tracking",
    )
    image_tag = nested(values[0], "quickwit", "image", "tag")
    require(
        isinstance(image_tag, str) and bool(image_tag),
        "Quickwit image tag must be explicit so Renovate tracks upstream releases",
    )
    require_equal(
        nested(values[0], "quickwit", "networkPolicy", "enabled"),
        True,
        "Quickwit network policy must be enabled",
    )
    require_equal(
        nested(values[0], "quickwit", "config", "ingest_api", "content_length_limit"),
        "16MiB",
        "Quickwit ingest body limit must leave headroom over Vector batches",
    )
    require_equal(
        nested(values[0], "quickwit", "podSecurityContext", "seccompProfile", "type"),
        "RuntimeDefault",
        "Quickwit pod seccomp profile",
    )
    require_equal(
        nested(values[0], "quickwit", "securityContext", "allowPrivilegeEscalation"),
        False,
        "Quickwit container privilege escalation",
    )
    require_contains(
        nested(values[0], "quickwit", "securityContext", "capabilities", "drop") or [],
        "ALL",
        "Quickwit container capabilities.drop",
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
        all("." not in field["name"] for field in leaves.values()),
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
        required_leaves <= set(leaves),
        f"access index mapping is missing leaves: {sorted(required_leaves - set(leaves))}",
    )
    require(
        any(
            field.get("name") == "original" and field.get("type") == "text"
            for field in leaves.values()
        ),
        "user_agent.original must be a text field",
    )
    require(
        not any(field.get("type") == "json" for field in leaves.values()),
        "typed access-log fields must use object mappings, not opaque JSON fields",
    )
    duration = leaves["http.server.request.duration"]
    require_equal(duration.get("type"), "f64", "http.server.request.duration type")
    require_equal(duration.get("fast"), True, "http.server.request.duration fast field")

    for field in leaves.values():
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
        [
            HELM,
            "template",
            "quickwit",
            str(chart),
            "--namespace",
            "quickwit-prod",
            "--api-versions",
            PROMETHEUS_API_VERSION,
        ]
    )
    manifests = Manifests("quickwit", load_yaml_documents(output))
    config_map = manifests.require("ConfigMap", "quickwit-bootstrap")
    checksum = (
        config_map.get("metadata", {}).get("annotations", {}).get(
            "quickwit.uplink.io/bootstrap-checksum"
        )
    )
    require(
        isinstance(checksum, str)
        and re.fullmatch(r"[0-9a-f]{64}", checksum) is not None,
        "Quickwit bootstrap ConfigMap must carry a sha256 bootstrap checksum annotation",
    )
    for safe_index_id, index_id in (
        ("vector-kubernetes-logs-v0-2", "vector-kubernetes_logs-v0_2"),
        ("traefik-access-logs-v0-1", "traefik-access_logs-v0_1"),
    ):
        job_name = f"quickwit-index-{safe_index_id}-{checksum[:8]}"
        require(
            len(job_name) <= 63,
            f"Quickwit bootstrap Job name too long: {job_name}",
        )
        job = manifests.require("Job", job_name)
        require_equal(
            job.get("metadata", {}).get("annotations", {}).get("helm.sh/hook"),
            "post-install,post-upgrade",
            f"Quickwit bootstrap Job {job_name}: hook annotation",
        )
        pod = pod_spec(job)
        require_equal(
            pod.get("automountServiceAccountToken"),
            False,
            f"Quickwit bootstrap Job {job_name}: automountServiceAccountToken",
        )
        require_equal(
            pod.get("securityContext", {}).get("seccompProfile", {}).get("type"),
            "RuntimeDefault",
            f"Quickwit bootstrap Job {job_name}: pod seccomp",
        )
        container = first_container(job, job_name)
        security = container.get("securityContext", {})
        require_equal(
            security.get("allowPrivilegeEscalation"),
            False,
            f"Quickwit bootstrap Job {job_name}: allowPrivilegeEscalation",
        )
        require_equal(
            security.get("readOnlyRootFilesystem"),
            True,
            f"Quickwit bootstrap Job {job_name}: readOnlyRootFilesystem",
        )
        require_contains(
            security.get("capabilities", {}).get("drop", []),
            "ALL",
            f"Quickwit bootstrap Job {job_name}: capabilities.drop",
        )
        require(
            container.get("envFrom") is None,
            f"Quickwit bootstrap Job {job_name}: must not inherit the B2 secret",
        )
        command = " ".join(container.get("command", []))
        require(
            index_id in command,
            f"Quickwit bootstrap Job {job_name}: missing index ID in command",
        )
        expected_endpoint = (
            "http://quickwit-metastore.quickwit-prod.svc.cluster.local:7280"
        )
        require_equal(
            command.count(expected_endpoint),
            2,
            f"Quickwit bootstrap Job {job_name}: endpoint URL must be rendered explicitly",
        )
        require(
            "${QW_CLUSTER_ENDPOINT}" not in command,
            f"Quickwit bootstrap Job {job_name}: command must not depend on shell expansion",
        )
        require(
            any(
                mount.get("mountPath") == "/tmp"
                for mount in container.get("volumeMounts", [])
            ),
            f"Quickwit bootstrap Job {job_name}: missing writable /tmp",
        )
    for key in (
        "vector-kubernetes_logs-v0_2.yaml",
        "traefik-access_logs-v0_1.yaml",
    ):
        require(
            key in config_map["data"],
            "Quickwit bootstrap ConfigMap must key the index config by index ID",
        )

    base_policy = manifests.require("NetworkPolicy", "quickwit-quickwit")
    base_ingress = base_policy["spec"].get("ingress", [])
    require(
        any(
            any(
                port.get("port") == 7280 and port.get("protocol") == "TCP"
                for port in rule.get("ports", [])
            )
            and rule.get("from") == [{"podSelector": {}}]
            for rule in base_ingress
        ),
        "Quickwit NetworkPolicy must permit intra-namespace traffic",
    )
    require(
        any(
            any(
                port.get("port") == 7280 and port.get("protocol") == "TCP"
                for port in rule.get("ports", [])
            )
            and rule.get("from")
            == [
                {
                    "namespaceSelector": {
                        "matchLabels": {"kubernetes.io/metadata.name": "monitoring"}
                    }
                }
            ]
            for rule in base_ingress
        ),
        "Quickwit NetworkPolicy must permit Prometheus metrics scraping",
    )
    indexer_policy = manifests.require("NetworkPolicy", "quickwit-quickwit-indexer")
    require_equal(
        indexer_policy["spec"].get("podSelector", {}).get("matchLabels", {}).get(
            "app.kubernetes.io/component"
        ),
        "indexer",
        "Quickwit indexer NetworkPolicy selector",
    )
    require_equal(
        indexer_policy["spec"].get("ingress", [{}])[0].get("from"),
        [
            {
                "namespaceSelector": {
                    "matchLabels": {"kubernetes.io/metadata.name": "vector"}
                },
                "podSelector": {
                    "matchLabels": {
                        "app.kubernetes.io/name": "vector",
                        "app.kubernetes.io/instance": "vector-aggregator",
                        "app.kubernetes.io/component": "Aggregator",
                    }
                },
            }
        ],
        "Quickwit indexer NetworkPolicy must admit only the Vector aggregator",
    )
    searcher_policy = manifests.require("NetworkPolicy", "quickwit-quickwit-searcher")
    require_equal(
        searcher_policy["spec"].get("podSelector", {}).get("matchLabels", {}).get(
            "app.kubernetes.io/component"
        ),
        "searcher",
        "Quickwit searcher NetworkPolicy selector",
    )
    require_equal(
        searcher_policy["spec"].get("ingress", [{}])[0].get("from"),
        [
            {
                "namespaceSelector": {
                    "matchLabels": {"kubernetes.io/metadata.name": "grafana"}
                },
                "podSelector": {"matchLabels": {"app.kubernetes.io/name": "grafana"}},
            }
        ],
        "Quickwit searcher NetworkPolicy must admit only Grafana",
    )

    for kind, name in (
        ("Deployment", "quickwit-control-plane"),
        ("Deployment", "quickwit-janitor"),
        ("Deployment", "quickwit-metastore"),
        ("StatefulSet", "quickwit-indexer"),
        ("StatefulSet", "quickwit-searcher"),
    ):
        workload = manifests.require(kind, name)
        pod = pod_spec(workload)
        require_equal(
            pod.get("securityContext", {}).get("seccompProfile", {}).get("type"),
            "RuntimeDefault",
            f"{kind}/{name}: pod seccomp profile",
        )
        for container in pod.get("containers", []):
            security = container.get("securityContext", {})
            require_equal(
                security.get("runAsNonRoot"),
                True,
                f"{kind}/{name}: runAsNonRoot",
            )
            require_equal(
                security.get("allowPrivilegeEscalation"),
                False,
                f"{kind}/{name}: allowPrivilegeEscalation",
            )
            require_contains(
                security.get("capabilities", {}).get("drop", []),
                "ALL",
                f"{kind}/{name}: capabilities.drop",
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
    quickwit_project = projects.require("AppProject", "quickwit")
    require_equal(
        quickwit_project["spec"].get("namespaceResourceBlacklist"),
        [],
        "AppProject/quickwit must allow NetworkPolicy",
    )
    quickwit_namespace = projects.require("Namespace", "quickwit-prod")
    require_equal(
        quickwit_namespace.get("metadata", {}).get("labels", {}).get(
            "pod-security.kubernetes.io/enforce"
        ),
        "restricted",
        "Namespace/quickwit-prod must enforce the restricted Pod Security Standard",
    )
    values = load_yaml_file(REPO_ROOT / "apps" / "values.yaml")[0]

    def inline_e2e(name: str) -> dict[str, Any]:
        for application in values.get("applications", []):
            if application.get("name") == name:
                return application.get("e2e") or {}
        for application_set in values.get("applicationSets", []):
            for element in application_set.get("elements", []):
                if element.get("name") == name:
                    return element.get("e2e") or {}
        fail(f"{name}: missing inline e2e metadata in apps/values.yaml")

    e2e_vector = inline_e2e("vector-aggregator").get("resources") or []
    require(
        any(
            item.get("kind") == "PrometheusRule"
            and item.get("namespace") == "vector"
            and item.get("name") == "vector-aggregator"
            for item in e2e_vector
        ),
        "Vector aggregator e2e resource assertions must include its PrometheusRule",
    )
    traefik_requires = inline_e2e("traefik").get("requires") or []
    require_contains(
        traefik_requires,
        "vector-aggregator",
        "Traefik e2e must deploy the Vector aggregator prerequisite",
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
        "otel-traces-v0_*" in datasources,
        "Grafana traces datasource must query both v0_7 and v0_9 trace indexes",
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
    require_equal(
        nested(normalized, "trace_id"),
        fixture["attributes"]["trace_id"],
        "trace_id",
    )
    require_equal(
        nested(normalized, "span_id"),
        fixture["attributes"]["span_id"],
        "span_id",
    )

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
        edge.pop(key, None)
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

    # Host/port edge cases: bracket stripping, invalid/negative port fallback,
    # negative retry count, unknown scheme (no null port), and raw-field caps.
    host_port = json.loads(json.dumps(fixture))
    host_port["attributes"]["RequestHost"] = "[2001:db8::1]"
    host_port["attributes"]["RequestPort"] = "-1"
    host_port["attributes"]["RetryAttempts"] = -3
    host_port_out = vector_vrl(host_port, source, workdir, "traefik-access-host-port")
    require_equal(
        nested(host_port_out, "server", "address"),
        "2001:db8::1",
        "bracketed IPv6 server.address",
    )
    require_equal(
        nested(host_port_out, "server", "port"),
        443,
        "invalid negative RequestPort falls back to scheme default",
    )
    require_equal(
        nested(host_port_out, "traefik", "retry_attempts"),
        0,
        "negative RetryAttempts clamps to zero",
    )

    unknown_scheme = json.loads(json.dumps(fixture))
    unknown_scheme["attributes"]["RequestScheme"] = "FTP"
    unknown_scheme["attributes"]["RequestPort"] = "-"
    unknown_scheme["attributes"]["RequestHost"] = "example.invalid"
    unknown_scheme_out = vector_vrl(
        unknown_scheme, source, workdir, "traefik-access-unknown-scheme"
    )
    require_equal(
        nested(unknown_scheme_out, "url", "scheme"), "ftp", "lowercased scheme"
    )
    require_equal(
        nested(unknown_scheme_out, "server", "address"),
        "example.invalid",
        "unknown-scheme server.address",
    )
    require(
        nested(unknown_scheme_out, "server", "port") is None,
        "unknown scheme with invalid port must omit server.port instead of emitting null",
    )

    long_fields = json.loads(json.dumps(fixture))
    long_fields["attributes"]["RouterName"] = "r" * 300
    long_fields["attributes"]["ServiceName"] = "😀" * 100
    long_fields["attributes"]["entryPointName"] = "e" * 300
    long_fields["attributes"]["RequestHost"] = "h" * 300
    long_out = vector_vrl(long_fields, source, workdir, "traefik-access-long")
    for field_path in (
        ("server", "address"),
        ("traefik", "entrypoint"),
        ("traefik", "router"),
        ("traefik", "service"),
    ):
        value = nested(long_out, *field_path)
        require(isinstance(value, str), f"{field_path} long value type")
        require(
            value.endswith("[TRUNCATED]"),
            f"{field_path} long value must be truncated",
        )
        require(
            len(value.encode("utf-8")) < 255,
            f"{field_path} truncated value must fit Quickwit raw token limit",
        )

    # ASCII Kubernetes router/service names are kept intact up to 240 bytes
    # instead of being cut at 60 characters; longer or multibyte values fall
    # back to the 60-character cut above.
    long_ascii = json.loads(json.dumps(fixture))
    long_ascii["attributes"]["RouterName"] = "a" * 100
    long_ascii["attributes"]["ServiceName"] = "s" * 240
    long_ascii["attributes"]["entryPointName"] = "websecure"
    long_ascii_out = vector_vrl(long_ascii, source, workdir, "traefik-access-long-ascii")
    require_equal(
        nested(long_ascii_out, "traefik", "router"),
        "a" * 100,
        "ASCII router names up to 240 bytes are kept intact",
    )
    require_equal(
        nested(long_ascii_out, "traefik", "service"),
        "s" * 240,
        "ASCII service names up to 240 bytes are kept intact",
    )

    # Query redaction normalizes key case, percent-encoding, bracket/numeric
    # suffixes, and separator/camelCase variants. Lowercase known methods are
    # not canonical OTel values and become _OTHER.
    redaction = json.loads(json.dumps(fixture))
    redaction["attributes"]["RequestMethod"] = "get"
    redaction_segments = [
        "Token=SECRET1",
        "%74oken=SECRET2",
        "foo=1",
        "api-key=SECRET3",
        "token[]=SECRET4",
        "view=full",
        "refresh_token=SECRET5",
        "accessToken=SECRET6",
        "refreshToken=SECRET7",
        "clientSecret=SECRET8",
        "secretKey=SECRET9",
        "privateKey=SECRET10",
        "access-token=SECRET11",
        "token+[]=SECRET12",
        "token%20[0]=SECRET13",
        "token.0=SECRET14",
        "x-api-key=SECRET15",
        "x-auth-token=SECRET16",
        "oauth_token=SECRET17",
    ]
    redaction["attributes"]["RequestPath"] = (
        "/p?" + "&".join(redaction_segments[:3]) + ";" + "&".join(redaction_segments[3:])
    )
    redaction_out = vector_vrl(redaction, source, workdir, "traefik-access-redaction")
    require_equal(
        nested(redaction_out, "http", "request", "method"), "_OTHER", "lowercase method"
    )
    require_equal(
        nested(redaction_out, "http", "request", "method_original"), "get", "lowercase original"
    )
    expected_queries = [
        "Token=REDACTED",
        "%74oken=REDACTED",
        "foo=1",
        "api-key=REDACTED",
        "token[]=REDACTED",
        "view=full",
        "refresh_token=REDACTED",
        "accessToken=REDACTED",
        "refreshToken=REDACTED",
        "clientSecret=REDACTED",
        "secretKey=REDACTED",
        "privateKey=REDACTED",
        "access-token=REDACTED",
        "token+[]=REDACTED",
        "token%20[0]=REDACTED",
        "token.0=REDACTED",
        "x-api-key=REDACTED",
        "x-auth-token=REDACTED",
        "oauth_token=REDACTED",
    ]
    require_equal(
        nested(redaction_out, "url", "query"),
        "&".join(expected_queries),
        "adversarial query redaction",
    )
    require(
        "SECRET" not in json.dumps(redaction_out),
        "redaction secrets must not survive in normalized output",
    )

    # Hijacked WebSocket upgrades: Traefik's capture middleware never sees a
    # WriteHeader before Hijack(), so DownstreamStatus and OriginStatus are 0
    # (entrypoint metrics report protocol=websocket, code=0). The normalizer
    # maps 0 to 101 Switching Protocols instead of aborting and dropping every
    # WebSocket request.
    websocket = json.loads(json.dumps(fixture))
    websocket["attributes"]["DownstreamStatus"] = 0
    websocket["attributes"]["OriginStatus"] = 0
    websocket["attributes"]["RequestProtocol"] = "HTTP/1.1"
    websocket["attributes"]["Duration"] = 12_000_000_000
    websocket_out = vector_vrl(websocket, source, workdir, "traefik-access-websocket")
    require_equal(
        nested(websocket_out, "http", "response", "status_code"),
        101,
        "hijacked WebSocket DownstreamStatus 0 maps to 101",
    )
    require(
        nested(websocket_out, "traefik", "origin_status_code") is None,
        "WebSocket OriginStatus 0 must be omitted",
    )
    require_equal(
        nested(websocket_out, "http", "server", "request", "duration"),
        12.0,
        "WebSocket duration stays the connection duration",
    )

    # Go's ResponseWriter and both Traefik proxies forward non-standard backend
    # statuses up to 999, so they are indexed as sent rather than aborted.
    nonstandard = json.loads(json.dumps(fixture))
    nonstandard["attributes"]["DownstreamStatus"] = 620
    nonstandard["attributes"]["OriginStatus"] = 620
    nonstandard_out = vector_vrl(nonstandard, source, workdir, "traefik-access-status-620")
    require_equal(
        nested(nonstandard_out, "http", "response", "status_code"),
        620,
        "non-standard backend status is preserved",
    )
    require_equal(
        nested(nonstandard_out, "traefik", "origin_status_code"),
        620,
        "non-standard origin status is preserved",
    )

    # Traefik subtracts wall-clock UTC timestamps for Duration, so a backward
    # clock step during a request yields a small negative value. Keep the record
    # with a zero duration instead of aborting.
    clock_step = json.loads(json.dumps(fixture))
    clock_step["attributes"]["Duration"] = -5
    clock_step_out = vector_vrl(clock_step, source, workdir, "traefik-access-negative-duration")
    require_equal(
        nested(clock_step_out, "http", "server", "request", "duration"),
        0.0,
        "negative Duration clamps to zero",
    )


    # Every emitted leaf must exist in the managed Quickwit mapping with the
    # right type, no nulls, and a token within Quickwit's raw-tokenizer limit.
    quickwit_values = load_yaml_file(QUICKWIT_CHART / "values.yaml")
    indexes = nested(quickwit_values[0], "quickwit", "seed", "indexes") or []
    access_index = next(
        index for index in indexes if nested(index, "index_id") == "traefik-access_logs-v0_1"
    )
    _, mapping_leaves = collect_mapping_fields(
        nested(access_index, "doc_mapping", "field_mappings") or []
    )

    def flatten_values(value: object, prefix: tuple[str, ...] = ()) -> dict[str, object]:
        values: dict[str, object] = {}
        assert isinstance(value, dict)
        for key, child in value.items():
            path = (*prefix, key)
            if isinstance(child, dict):
                values.update(flatten_values(child, path))
            else:
                values[".".join(path)] = child
        return values

    def check_mapped_value(label: str, path: str, value: object, field: dict[str, Any]) -> None:
        require(value is not None, f"{label}: {path} must not be null")
        field_type = field.get("type")
        if field_type == "u64":
            require(
                isinstance(value, int) and not isinstance(value, bool) and value >= 0,
                f"{label}: {path} must be a non-negative integer, got {value!r}",
            )
        elif field_type == "f64":
            require(
                isinstance(value, (int, float)) and not isinstance(value, bool),
                f"{label}: {path} must be numeric, got {value!r}",
            )
        elif field_type == "text":
            require(isinstance(value, str), f"{label}: {path} must be a string")
            if field.get("tokenizer") == "raw":
                require(
                    len(value.encode("utf-8")) < 255,
                    f"{label}: {path} exceeds Quickwit raw tokenizer byte limit",
                )
        elif field_type == "ip":
            require(isinstance(value, str), f"{label}: {path} must be an IP string")
            try:
                ipaddress.ip_address(value)
            except ValueError:
                fail(f"{label}: {path} is not a valid IP address: {value!r}")
        elif field_type == "datetime":
            require(isinstance(value, str), f"{label}: {path} must be a timestamp string")
        else:
            fail(f"{label}: unsupported mapping type {field_type!r} for {path}")

    outputs = {
        "base": normalized,
        "edge": edge_out,
        "host_port": host_port_out,
        "unknown_scheme": unknown_scheme_out,
        "long": long_out,
        "long_ascii": long_ascii_out,
        "redaction": redaction_out,
        "websocket": websocket_out,
        "status_620": nonstandard_out,
        "negative_duration": clock_step_out,
    }
    for label, output in outputs.items():
        emitted = flatten_values(output)
        unmapped = set(emitted) - set(mapping_leaves)
        require(
            not unmapped,
            f"{label} normalized output has unmapped fields: {sorted(unmapped)}",
        )
        for path, value in emitted.items():
            check_mapped_value(label, path, value, mapping_leaves[path])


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
                "name": "non-numeric status aborts and drops the event",
                "inputs": [
                    {
                        "insert_at": "normalize_traefik_access",
                        "type": "log",
                        "log_fields": {
                            **fixture,
                            "attributes": {
                                **fixture["attributes"],
                                "DownstreamStatus": "not-a-number",
                            },
                        },
                    }
                ],
                "no_outputs_from": ["normalize_traefik_access"],
            },
            {
                "name": "non-numeric duration aborts and drops the event",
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
            {
                "name": "runtime type error drops the event",
                "inputs": [
                    {
                        "insert_at": "normalize_traefik_access",
                        "type": "log",
                        "log_fields": {
                            **fixture,
                            "attributes": {
                                **fixture["attributes"],
                                "RequestMethod": 123,
                            },
                        },
                    }
                ],
                "no_outputs_from": ["normalize_traefik_access"],
            },
            {
                "name": "negative duration clamps to zero and keeps the event",
                "inputs": [
                    {
                        "insert_at": "normalize_traefik_access",
                        "type": "log",
                        "log_fields": {
                            **fixture,
                            "attributes": {
                                **fixture["attributes"],
                                "Duration": -5,
                            },
                        },
                    }
                ],
                "outputs": [
                    {
                        "extract_from": "normalize_traefik_access",
                        "conditions": [
                            {
                                "type": "vrl",
                                "source": "assert_eq!(.http.server.request.duration, 0.0)",
                            }
                        ],
                    }
                ],
            },
            {
                "name": "hijacked websocket status 0 maps to 101 and normalizes",
                "inputs": [
                    {
                        "insert_at": "normalize_traefik_access",
                        "type": "log",
                        "log_fields": {
                            **fixture,
                            "attributes": {
                                **fixture["attributes"],
                                "DownstreamStatus": 0,
                                "OriginStatus": 0,
                                "RequestProtocol": "HTTP/1.1",
                            },
                        },
                    }
                ],
                "outputs": [
                    {
                        "extract_from": "normalize_traefik_access",
                        "conditions": [
                            {
                                "type": "vrl",
                                "source": (
                                    "assert_eq!(.http.response.status_code, 101)\n"
                                    "assert!(!exists(.traefik.origin_status_code))"
                                ),
                            }
                        ],
                    }
                ],
            },
            {
                "name": "out-of-range status aborts and drops the event",
                "inputs": [
                    {
                        "insert_at": "normalize_traefik_access",
                        "type": "log",
                        "log_fields": {
                            **fixture,
                            "attributes": {
                                **fixture["attributes"],
                                "DownstreamStatus": 1000,
                            },
                        },
                    }
                ],
                "no_outputs_from": ["normalize_traefik_access"],
            },
            {
                "name": "negative request size aborts and drops the event",
                "inputs": [
                    {
                        "insert_at": "normalize_traefik_access",
                        "type": "log",
                        "log_fields": {
                            **fixture,
                            "attributes": {
                                **fixture["attributes"],
                                "RequestContentSize": -5,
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


def _pb_varint(value: int) -> bytes:
    out = bytearray()
    while True:
        byte = value & 0x7F
        value >>= 7
        if value:
            out.append(byte | 0x80)
        else:
            out.append(byte)
            return bytes(out)


def _pb_bytes(field: int, data: bytes) -> bytes:
    return _pb_varint((field << 3) | 2) + _pb_varint(len(data)) + data


def _pb_any_string(value: str) -> bytes:
    return _pb_bytes(1, value.encode("utf-8"))


def _pb_any_int(value: int) -> bytes:
    return _pb_varint((3 << 3) | 0) + _pb_varint(value)


def _pb_key_value(key: str, value: object) -> bytes:
    encoded = _pb_any_int(value) if isinstance(value, int) else _pb_any_string(str(value))
    return _pb_bytes(1, key.encode("utf-8")) + _pb_bytes(2, encoded)


def build_otlp_logs_payload(event: dict[str, Any]) -> bytes:
    attributes = b"".join(
        _pb_bytes(6, _pb_key_value(key, value))
        for key, value in event["attributes"].items()
    )
    resource = b"".join(
        _pb_bytes(1, _pb_key_value(key, value))
        for key, value in event["resources"].items()
    )
    timestamp_ns = 1_700_000_000_000_000_000
    log_record = (
        _pb_varint((1 << 3) | 1)
        + struct.pack("<Q", timestamp_ns)
        + _pb_varint((11 << 3) | 1)
        + struct.pack("<Q", timestamp_ns)
        + attributes
        + _pb_bytes(5, _pb_any_string("{}"))
    )
    scope_logs = _pb_bytes(2, log_record)
    resource_logs = _pb_bytes(1, resource) + _pb_bytes(2, scope_logs)
    return _pb_bytes(1, resource_logs)


def free_local_port() -> int:
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return int(sock.getsockname()[1])


def check_otlp_source_decode(config: VectorConfig, workdir: Path) -> None:
    assert VECTOR is not None
    fixture = json.loads(
        (REPO_ROOT / "hack" / "ci" / "testdata" / "traefik-access-otel-event.json").read_text(
            encoding="utf-8"
        )
    )
    source = nested(config.document, "transforms", "normalize_traefik_access", "source")
    require(isinstance(source, str), "Traefik normalizer VRL source is missing")
    http_port = free_local_port()
    grpc_port = free_local_port()
    output_path = workdir / "otlp-source-output.jsonl"
    local_config = {
        "data_dir": str(workdir / "otlp-source-data"),
        "api": {"enabled": False},
        "sources": {
            "traefik_otel": {
                "type": "opentelemetry",
                "grpc": {"address": f"127.0.0.1:{grpc_port}"},
                "http": {"address": f"127.0.0.1:{http_port}"},
            }
        },
        "transforms": {
            "normalize_traefik_access": {
                "type": "remap",
                "inputs": ["traefik_otel.logs"],
                "drop_on_error": True,
                "drop_on_abort": True,
                "source": source,
            }
        },
        "sinks": {
            "out": {
                "type": "file",
                "inputs": ["normalize_traefik_access"],
                "path": str(output_path),
                "encoding": {"codec": "json"},
            }
        },
    }
    config_path = workdir / "otlp-source-config.yaml"
    config_path.write_text(yaml.safe_dump(local_config, sort_keys=False), encoding="utf-8")
    env = dict(os.environ, VECTOR_LOG="error")
    process = subprocess.Popen(
        [VECTOR, "--config", str(config_path)],
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        env=env,
    )
    try:
        ready = False
        for _ in range(100):
            if process.poll() is not None:
                break
            try:
                with socket.create_connection(("127.0.0.1", http_port), timeout=0.2):
                    ready = True
                    break
            except OSError:
                time.sleep(0.1)
        if not ready:
            process.terminate()
            try:
                _, stderr = process.communicate(timeout=5)
            except subprocess.TimeoutExpired:
                process.kill()
                _, stderr = process.communicate(timeout=5)
            fail(f"OTLP source did not start: {stderr.strip()}")

        request = urllib.request.Request(
            f"http://127.0.0.1:{http_port}/v1/logs",
            data=build_otlp_logs_payload(fixture),
            method="POST",
            headers={"Content-Type": "application/x-protobuf"},
        )
        with urllib.request.urlopen(request, timeout=5) as response:
            require_equal(response.status, 200, "OTLP source HTTP status")

        line = ""
        for _ in range(100):
            if output_path.exists() and output_path.stat().st_size > 0:
                line = output_path.read_text(encoding="utf-8").splitlines()[0]
                break
            time.sleep(0.1)
        require(line, "OTLP source test produced no normalized output")
        normalized = json.loads(line)
        require_equal(
            nested(normalized, "http", "request", "method"),
            "GET",
            "OTLP source decoded method",
        )
        require_equal(
            nested(normalized, "url", "query"),
            "from=now-6h&token=REDACTED&view=full",
            "OTLP source decoded query redaction",
        )
        require_equal(
            nested(normalized, "server", "address"),
            "grafana.infra.rwx.im",
            "OTLP source decoded server.address",
        )
        require_equal(
            nested(normalized, "server", "port"),
            443,
            "OTLP source decoded server.port",
        )
        require_equal(
            nested(normalized, "trace_id"),
            fixture["attributes"]["trace_id"],
            "OTLP source decoded trace_id",
        )
        require_equal(
            nested(normalized, "span_id"),
            fixture["attributes"]["span_id"],
            "OTLP source decoded span_id",
        )
    finally:
        process.terminate()
        try:
            process.communicate(timeout=5)
        except subprocess.TimeoutExpired:
            process.kill()
            process.communicate(timeout=5)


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
    require_equal(
        nested(values[0], "traefik", "experimental", "otlpLogs"),
        True,
        "Traefik experimental OTLP logs feature gate",
    )
    resources = nested(values[0], "traefik", "resources")
    require(
        nested(resources, "requests", "cpu")
        and nested(resources, "requests", "memory")
        and nested(resources, "limits", "cpu")
        and nested(resources, "limits", "memory"),
        "Traefik resource requests and limits must be set",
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
        check_otlp_source_decode(aggregator_config, workdir)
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
