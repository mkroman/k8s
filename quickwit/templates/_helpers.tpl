{{/*
Bootstrap helpers.

The bootstrap Job is a Helm/Argo CD PostSync hook, so Argo CD excludes it from
the Application's out-of-sync comparison. The bootstrap ConfigMap carries a
checksum annotation derived from this helper: any command, template material,
index config, image, or security-context change updates the normal ConfigMap
resource, which makes Argo CD sync and run the updated hook Job. The Job name
also includes the short checksum so a previously failed fixed-name hook Job
cannot block a later run.
*/}}
{{- define "quickwit.wrapper.clusterEndpoint" -}}
{{- $quickwit := .Subcharts.quickwit -}}
{{- printf "http://%s-metastore.%s.svc.%s:7280" (include "quickwit.fullname" $quickwit) .Release.Namespace ($quickwit.Values.clusterDomain | default "cluster.local") -}}
{{- end -}}

{{- define "quickwit.wrapper.bootstrapCommand" -}}
{{- $root := .root -}}
{{- $endpoint := include "quickwit.wrapper.clusterEndpoint" $root -}}
{{- printf "quickwit index describe --index '%s' --endpoint '%s' || quickwit index create --index-config '%s' --endpoint '%s'" .indexId $endpoint .indexConfig $endpoint -}}
{{- end -}}

{{- define "quickwit.wrapper.bootstrapChecksum" -}}
{{- $root := . -}}
{{- $quickwit := .Subcharts.quickwit -}}
{{- $material := list "bootstrap-template-v2" (include "quickwit.image" $quickwit) (toYaml $quickwit.Values.podSecurityContext) (toYaml $quickwit.Values.securityContext) (toYaml $quickwit.Values.bootstrap) (toYaml $quickwit.Values.seed.indexes) -}}
{{- range $index := $quickwit.Values.seed.indexes -}}
{{- $indexId := $index.index_id -}}
{{- $material = append $material (include "quickwit.wrapper.bootstrapCommand" (dict "root" $root "quickwit" $quickwit "indexId" $indexId "indexConfig" (printf "%s.yaml" $indexId))) -}}
{{- end -}}
{{- join "\n" $material | sha256sum -}}
{{- end -}}
