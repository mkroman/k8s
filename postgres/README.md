# PostgreSQL

## Purpose
PostgreSQL database manifests and configurations.

## Deployment Method
Kustomize

## Configuration
Primary configuration can be found in: `postgres/kustomization.yaml`

## Monitoring
`manifests/podmonitor.yaml` scrapes the CloudNativePG instance metrics. Its
`metricRelabelings` rename the CNPG `cluster` label to `cnpg_cluster` so it does
not collide with the reserved Kubernetes-cluster label from Prometheus external
labels. See [`docs/metric-label-contract.md`](../docs/metric-label-contract.md).
