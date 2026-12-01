{{/*
Common labels for the wrapper-owned resources. The prefix is deliberately
distinct from the upstream chart's `onepassword-connect.*` helpers, which are
rendered from the same template namespace.
*/}}
{{- define "onepassword-connect.wrapper.labels" -}}
helm.sh/chart: {{ printf "%s-%s" .Chart.Name .Chart.Version | replace "+" "_" | trunc 63 | trimSuffix "-" }}
app.kubernetes.io/name: {{ .Chart.Name }}
app.kubernetes.io/instance: {{ .Release.Name }}
{{- if .Chart.AppVersion }}
app.kubernetes.io/version: {{ .Chart.AppVersion | quote }}
{{- end }}
app.kubernetes.io/managed-by: {{ .Release.Service }}
app.kubernetes.io/part-of: onepassword-connect
{{- end }}

{{/*
Service port (and port name) the Connect API listens on, following
connect.tls.enabled. The upstream chart is named `connect`, so its values are
nested under the dependency key: .Values.connect.connect.
*/}}
{{- define "onepassword-connect.wrapper.apiPort" -}}
{{- if .Values.connect.connect.tls.enabled -}}
{{ .Values.connect.connect.api.httpsPort }}
{{- else -}}
{{ .Values.connect.connect.api.httpPort }}
{{- end -}}
{{- end }}

{{- define "onepassword-connect.wrapper.apiPortName" -}}
{{- if .Values.connect.connect.tls.enabled -}}
{{ .Values.connect.connect.api.name }}-https
{{- else -}}
{{ .Values.connect.connect.api.name }}
{{- end -}}
{{- end }}
