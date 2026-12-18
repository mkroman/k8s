#!/usr/bin/env python3
"""Validate Grafana dashboards managed from this repository.

The dashboards under grafana/dashboards are provisioned by the Grafana chart's
dashboard sidecar.  They must stay portable: Prometheus panels use the "$datasource" dashboard
variable instead of a hard-coded datasource UID. Dashboards that also query
Quickwit may declare additional datasource variables (for example
"$logs_datasource") whose current selection is scoped by a regex to a
provisioned datasource name, never a datasource UID.
"""

from __future__ import annotations

import json
import re
import sys
from pathlib import Path
from typing import Any

REPO_ROOT = Path(__file__).resolve().parents[2]
DASHBOARD_DIR = REPO_ROOT / "grafana" / "dashboards"

BUILTIN_DATASOURCES = {"-- Grafana --", "-- Mixed --", "-- Dashboard --", "__expr__"}
NON_DATA_PANELS = {"row", "text", "alertlist"}
QUICKWIT_METRIC_TYPES = {"logs"}
DATASOURCE_CONFIGMAP = REPO_ROOT / "grafana" / "templates" / "configmap.datasources.yaml"


def datasource_uid(ref: Any) -> str | None:
    """Return the uid/name part of a datasource reference."""
    if isinstance(ref, str):
        return ref
    if isinstance(ref, dict):
        uid = ref.get("uid")
        return uid if isinstance(uid, str) else None
    return None


def is_builtin(ref: Any) -> bool:
    return datasource_uid(ref) in BUILTIN_DATASOURCES


def variable_refs(name: str) -> set[str]:
    return {f"${name}", "${" + name + "}"}


def error(file: Path, message: str) -> None:
    print(f"::error file={file.relative_to(REPO_ROOT)}::{message}")


def provisioned_datasources() -> list[dict[str, str]]:
    """Parse name/uid entries from the datasources block of the ConfigMap."""
    lines = DATASOURCE_CONFIGMAP.read_text(encoding="utf-8").splitlines()
    in_datasources = False
    entries: list[dict[str, str]] = []
    current: dict[str, str] | None = None
    for line in lines:
        stripped = line.strip()
        if stripped == "datasources:":
            in_datasources = True
            continue
        if not in_datasources:
            continue
        name_match = re.match(r"^\s*-\s+name:\s*([A-Za-z0-9._-]+)\s*$", line)
        if name_match:
            current = {"name": name_match.group(1)}
            entries.append(current)
            continue
        uid_match = re.match(r"^\s+uid:\s*([A-Za-z0-9._-]+)\s*$", line)
        if uid_match and current is not None:
            current["uid"] = uid_match.group(1)
    return entries


def provisioned_datasource_names() -> set[str]:
    """Names declared by the provisioned Grafana datasource ConfigMap."""
    return {entry["name"] for entry in provisioned_datasources() if "name" in entry}


def validate_datasource(
    file: Path,
    location: str,
    ref: Any,
    problems: list[str],
    allowed_refs: set[str],
    plugin_by_ref: dict[str, str],
) -> None:
    if ref is None:
        return
    if is_builtin(ref):
        return
    uid = datasource_uid(ref)
    if uid in allowed_refs:
        expected_plugin = plugin_by_ref.get(uid or "")
        actual_type = ref.get("type") if isinstance(ref, dict) else None
        if actual_type is not None and expected_plugin is not None and actual_type != expected_plugin:
            problems.append(
                f"{location}: datasource type {actual_type!r} does not match variable plugin {expected_plugin!r}"
            )
        return
    problems.append(
        f"{location}: datasource must use one of {sorted(allowed_refs)} or a built-in datasource, got {ref!r}"
    )


def validate_datasource_variables(
    variables: list[Any], problems: list[str]
) -> tuple[set[str], dict[str, str]]:
    """Validate datasource variables and return allowed refs and plugin map."""
    datasource_vars = [
        variable
        for variable in variables
        if isinstance(variable, dict) and variable.get("type") == "datasource"
    ]
    named_datasource = [
        variable
        for variable in variables
        if isinstance(variable, dict) and variable.get("name") == "datasource"
    ]
    allowed_refs = set(variable_refs("datasource"))
    plugin_by_ref: dict[str, str] = {}

    if len(named_datasource) != 1 or named_datasource[0].get("type") != "datasource":
        problems.append("templating must contain exactly one datasource variable named 'datasource'")
    else:
        variable = named_datasource[0]
        if variable.get("query") != "prometheus":
            problems.append("variable 'datasource' must select the 'prometheus' plugin")
        current = variable.get("current") or {}
        value = current.get("value")
        if not value:
            problems.append("variable 'datasource' must have a current value")
        elif value != "default" and not str(value).startswith("$"):
            problems.append(
                "variable 'datasource' must use 'default' or a variable reference, "
                f"not a hard-coded datasource UID ({value!r})"
            )
        plugin_by_ref["$datasource"] = "prometheus"
        plugin_by_ref["${datasource}"] = "prometheus"

    provisioned_entries = provisioned_datasources()
    seen_names: set[str] = set()
    seen_uids: set[str] = set()
    for entry in provisioned_entries:
        name = entry.get("name")
        uid = entry.get("uid")
        if not name or not uid:
            problems.append(
                "provisioned datasource entry must declare both name and uid: "
                f"{entry!r}"
            )
            continue
        if name in seen_names:
            problems.append(f"duplicate provisioned datasource name: {name!r}")
        if uid in seen_uids:
            problems.append(f"duplicate provisioned datasource uid: {uid!r}")
        seen_names.add(name)
        seen_uids.add(uid)
    provisioned_names = provisioned_datasource_names()
    for variable in datasource_vars:
        name = variable.get("name")
        if not isinstance(name, str) or name == "datasource":
            continue
        plugin = variable.get("query")
        if plugin != "quickwit-quickwit-datasource":
            problems.append(
                f"variable {name!r}: additional datasource variables must use "
                f"'quickwit-quickwit-datasource', got {plugin!r}"
            )
            continue
        current = variable.get("current") or {}
        value = current.get("value")
        if not isinstance(value, str) or not value:
            problems.append(f"variable {name!r} must have a current datasource name")
            continue
        if value not in provisioned_names:
            problems.append(
                f"variable {name!r}: current value {value!r} is not declared in "
                f"{DATASOURCE_CONFIGMAP.relative_to(REPO_ROOT)}"
            )
        regex = variable.get("regex")
        if not isinstance(regex, str) or not regex.startswith("/") or not regex.endswith("/"):
            problems.append(
                f"variable {name!r}: must scope the provisioned datasource name with a /regex/"
            )
        else:
            import re

            try:
                matches = re.fullmatch(regex[1:-1], value) is not None
            except re.error as exc:
                problems.append(f"variable {name!r}: invalid regex {regex!r}: {exc}")
                matches = False
            if not matches:
                problems.append(
                    f"variable {name!r}: current value {value!r} does not fully match regex {regex!r}"
                )
        refs = variable_refs(name)
        allowed_refs.update(refs)
        for ref in refs:
            plugin_by_ref[ref] = plugin

    return allowed_refs, plugin_by_ref


def validate_dashboard(file: Path) -> list[str]:
    problems: list[str] = []

    try:
        dashboard = json.loads(file.read_text())
    except (OSError, json.JSONDecodeError) as exc:
        return [f"invalid JSON: {exc}"]

    if not isinstance(dashboard, dict):
        return ["dashboard JSON must be an object"]

    uid = dashboard.get("uid")
    if not isinstance(uid, str) or not uid:
        problems.append("dashboard is missing a stable uid")

    title = dashboard.get("title")
    if not isinstance(title, str) or not title:
        problems.append("dashboard is missing a title")

    if "id" in dashboard:
        problems.append("remove the numeric 'id' field; the dashboard is identified by uid")
    if "version" in dashboard:
        problems.append("remove the 'version' field; Grafana manages it")

    variables = (dashboard.get("templating") or {}).get("list") or []
    allowed_refs, plugin_by_ref = validate_datasource_variables(variables, problems)

    panels = dashboard.get("panels")
    if not isinstance(panels, list) or not panels:
        problems.append("dashboard must contain at least one panel")
        return problems

    seen_ids: set[int] = set()

    def validate_panel(panel: object, location_prefix: str) -> None:
        if not isinstance(panel, dict):
            problems.append(f"{location_prefix} must be an object")
            return

        panel_id = panel.get("id")
        if not isinstance(panel_id, int):
            problems.append(f"{location_prefix} is missing an integer id")
        elif panel_id in seen_ids:
            problems.append(f"duplicate panel id {panel_id}")
        else:
            seen_ids.add(panel_id)

        panel_title = panel.get("title", "")
        if not isinstance(panel_title, str):
            problems.append(f"{location_prefix} is missing a title")

        panel_type = panel.get("type")
        if panel_type == "table-old":
            problems.append(
                f"{location_prefix} uses removed type 'table-old'; migrate it to 'table'"
            )

        location = (
            f"panel {panel_id or location_prefix} "
            f"({panel_title or 'untitled'})"
        )
        requires_datasource = panel_type not in NON_DATA_PANELS
        if requires_datasource and panel.get("datasource") is None:
            problems.append(f"{location}: missing datasource")
        if requires_datasource:
            validate_datasource(
                file,
                f"{location} datasource",
                panel.get("datasource"),
                problems,
                allowed_refs,
                plugin_by_ref,
            )

        targets = panel.get("targets") or []
        if requires_datasource:
            if not targets:
                problems.append(f"{location}: non-row panel has no targets")
            for target_index, target in enumerate(targets):
                if not isinstance(target, dict):
                    problems.append(f"{location} target {target_index}: must be an object")
                    continue
                target_location = f"{location} target {target.get('refId', target_index)}"
                target_ds = target.get("datasource") or panel.get("datasource")
                target_uid = datasource_uid(target_ds) or ""
                target_plugin = plugin_by_ref.get(target_uid)
                target_type = target_ds.get("type") if isinstance(target_ds, dict) else None
                if target_type == "__expr__" or target_uid == "__expr__":
                    if not target.get("expression") and not target.get("expr"):
                        problems.append(f"{target_location}: expression target is missing expression")
                elif target_plugin == "quickwit-quickwit-datasource":
                    metrics = target.get("metrics")
                    if not isinstance(metrics, list) or not metrics:
                        problems.append(f"{target_location}: Quickwit target is missing metrics")
                    else:
                        for metric_index, metric in enumerate(metrics):
                            if not isinstance(metric, dict) or not isinstance(metric.get("type"), str):
                                problems.append(
                                    f"{target_location}: Quickwit metric {metric_index} is missing a type"
                                )
                            elif metric["type"] not in QUICKWIT_METRIC_TYPES:
                                problems.append(
                                    f"{target_location}: Quickwit metric {metric_index} has unsupported "
                                    f"type {metric['type']!r}; expected one of {sorted(QUICKWIT_METRIC_TYPES)}"
                                )
                    if not isinstance(target.get("query"), str) or not target.get("query"):
                        problems.append(f"{target_location}: Quickwit target is missing query")
                elif not target.get("expr"):
                    problems.append(f"{target_location}: missing expr")
                validate_datasource(
                    file,
                    f"{target_location} datasource",
                    target.get("datasource"),
                    problems,
                    allowed_refs,
                    plugin_by_ref,
                )

        nested_panels = panel.get("panels")
        if nested_panels is not None:
            if not isinstance(nested_panels, list):
                problems.append(f"{location}: nested panels must be a list")
            else:
                for nested_index, nested_panel in enumerate(nested_panels):
                    validate_panel(nested_panel, f"{location} nested[{nested_index}]")

    for index, panel in enumerate(panels):
        validate_panel(panel, f"panels[{index}]")

    return problems


def main() -> int:
    files = sorted(DASHBOARD_DIR.rglob("*.json"))
    if not files:
        print(f"No dashboards found in {DASHBOARD_DIR.relative_to(REPO_ROOT)}.")
        return 0

    failures = 0
    for file in files:
        problems = validate_dashboard(file)
        if problems:
            failures += 1
            for problem in problems:
                error(file, problem)
        else:
            print(f"OK {file.relative_to(REPO_ROOT)}")

    if failures:
        print(f"\n{failures} dashboard(s) failed validation.", file=sys.stderr)
        return 1

    print(f"\nValidated {len(files)} dashboard(s).")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
