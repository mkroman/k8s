{{/*
Full name matching the upstream Spegel chart's `spegel.fullname` helper, using
the subchart values nested under `.Values.spegel`. The ServiceMonitor default
job label is the metrics Service name, which is this full name.
*/}}
{{- define "spegel.monitoring.fullname" -}}
{{- if .Values.spegel.fullnameOverride -}}
{{- .Values.spegel.fullnameOverride | trunc 63 | trimSuffix "-" -}}
{{- else -}}
{{- $name := default .Chart.Name .Values.spegel.nameOverride -}}
{{- if contains $name .Release.Name -}}
{{- .Release.Name | trunc 63 | trimSuffix "-" -}}
{{- else -}}
{{- printf "%s-%s" .Release.Name $name | trunc 63 | trimSuffix "-" -}}
{{- end -}}
{{- end -}}
{{- end -}}

{{/*
Release namespace, honoring the upstream chart's `spegel.namespaceOverride`.
*/}}
{{- define "spegel.monitoring.namespace" -}}
{{- default .Release.Namespace .Values.spegel.namespaceOverride -}}
{{- end -}}
