{{/*
Expand the name of the chart.
*/}}
{{- define "vesper-control-plane.name" -}}
{{- default .Chart.Name .Values.nameOverride | trunc 63 | trimSuffix "-" }}
{{- end }}

{{/*
Create a default fully qualified app name.
*/}}
{{- define "vesper-control-plane.fullname" -}}
{{- if .Values.fullnameOverride }}
{{- .Values.fullnameOverride | trunc 63 | trimSuffix "-" }}
{{- else }}
{{- $name := default .Chart.Name .Values.nameOverride }}
{{- if contains $name .Release.Name }}
{{- .Release.Name | trunc 63 | trimSuffix "-" }}
{{- else }}
{{- printf "%s-%s" .Release.Name $name | trunc 63 | trimSuffix "-" }}
{{- end }}
{{- end }}
{{- end }}

{{/*
Create chart name and version as used by the chart label.
*/}}
{{- define "vesper-control-plane.chart" -}}
{{- printf "%s-%s" .Chart.Name .Chart.Version | replace "+" "_" | trunc 63 | trimSuffix "-" }}
{{- end }}

{{/*
Common labels.
*/}}
{{- define "vesper-control-plane.labels" -}}
helm.sh/chart: {{ include "vesper-control-plane.chart" . }}
{{ include "vesper-control-plane.selectorLabels" . }}
{{- if .Chart.AppVersion }}
app.kubernetes.io/version: {{ .Chart.AppVersion | quote }}
{{- end }}
app.kubernetes.io/component: control-plane
app.kubernetes.io/managed-by: {{ .Release.Service }}
{{- end }}

{{/*
Selector labels.
*/}}
{{- define "vesper-control-plane.selectorLabels" -}}
app.kubernetes.io/name: {{ include "vesper-control-plane.name" . }}
app.kubernetes.io/instance: {{ .Release.Name }}
{{- end }}

{{/*
Container image reference.
*/}}
{{- define "vesper-control-plane.image" -}}
{{- if .Values.image.digest }}
{{- printf "%s@%s" .Values.image.repository .Values.image.digest }}
{{- else }}
{{- $tag := default .Chart.AppVersion .Values.image.tag }}
{{- printf "%s:%s" .Values.image.repository $tag }}
{{- end }}
{{- end }}

{{/*
Name of the ServiceAccount to use.
*/}}
{{- define "vesper-control-plane.serviceAccountName" -}}
{{- if .Values.serviceAccount.create }}
{{- default (include "vesper-control-plane.fullname" .) .Values.serviceAccount.name }}
{{- else }}
{{- default "default" .Values.serviceAccount.name }}
{{- end }}
{{- end }}

{{/*
Name of the ServiceAccount for the migration hook Job.
*/}}
{{- define "vesper-control-plane.migrateServiceAccountName" -}}
{{- if .Values.migrations.serviceAccountName }}
{{- .Values.migrations.serviceAccountName }}
{{- else }}
{{- include "vesper-control-plane.serviceAccountName" . }}
{{- end }}
{{- end }}

{{/*
Name of the ReadWriteOnce PVC backing BLOB_DIR.
*/}}
{{- define "vesper-control-plane.blobClaimName" -}}
{{- if .Values.persistence.existingClaim }}
{{- .Values.persistence.existingClaim }}
{{- else }}
{{- printf "%s-blobs" (include "vesper-control-plane.fullname" .) | trunc 63 | trimSuffix "-" }}
{{- end }}
{{- end }}

{{/*
Resolved writable path for SEARCH_INDEX_DIR.
Defaults inside `persistence.mountPath` (dot-prefixed so `blob::Store::list_buckets`
skips it) so `vesper serve` persists its search index under `readOnlyRootFilesystem: true`.
*/}}
{{- define "vesper-control-plane.searchIndexDir" -}}
{{- if .Values.config.searchIndexDir }}
{{- .Values.config.searchIndexDir }}
{{- else }}
{{- printf "%s/.search-index" (trimSuffix "/" .Values.persistence.mountPath) }}
{{- end }}
{{- end }}

{{/*
Bundled PostgreSQL resource name and Secret name.
*/}}
{{- define "vesper-control-plane.postgresqlFullname" -}}
{{- printf "%s-postgresql" (include "vesper-control-plane.fullname" .) | trunc 63 | trimSuffix "-" }}
{{- end }}

{{- define "vesper-control-plane.postgresqlSecretName" -}}
{{- if .Values.postgresql.auth.existingSecret }}
{{- .Values.postgresql.auth.existingSecret }}
{{- else }}
{{- printf "%s-postgresql" (include "vesper-control-plane.fullname" .) | trunc 63 | trimSuffix "-" }}
{{- end }}
{{- end }}

{{/*
Resolved Secret name and key for DATABASE_URL.
*/}}
{{- define "vesper-control-plane.databaseSecretName" -}}
{{- if .Values.database.existingSecret }}
{{- .Values.database.existingSecret }}
{{- else }}
{{- include "vesper-control-plane.postgresqlSecretName" . }}
{{- end }}
{{- end }}

{{- define "vesper-control-plane.databaseSecretKey" -}}
{{- if .Values.database.existingSecret }}
{{- .Values.database.secretKey }}
{{- else }}
{{- print "DATABASE_URL" }}
{{- end }}
{{- end }}

{{/*
Effective schema migrations execution mode:
- "initContainer" (and legacy alias "auto") runs `vesper migrate` as a
  Deployment initContainer before `vesper serve`, after chart-managed
  ServiceAccount/Secrets/PVCs/sidecars are created.
- "hook" runs `vesper migrate` as a `pre-install,pre-upgrade` Helm hook Job.
*/}}
{{- define "vesper-control-plane.migrationsMode" -}}
{{- if eq .Values.migrations.mode "auto" -}}
initContainer
{{- else -}}
{{- .Values.migrations.mode -}}
{{- end -}}
{{- end }}

{{/*
Fail-fast chart contract guards matching Vesper's Rust runtime invariants.
*/}}
{{- define "vesper-control-plane.validate" -}}
{{- if ne (int .Values.replicaCount) 1 -}}
{{- fail "vesper-control-plane: replicaCount must be 1 (single-writer Hub, AppWorkers, and ReadWriteOnce BLOB_DIR do not support horizontal scaling)" -}}
{{- end -}}
{{- if .Values.dev.noSignin -}}
{{- $isLoopback := or (hasPrefix "http://localhost" .Values.publicUrl) (hasPrefix "http://127.0.0.1" .Values.publicUrl) -}}
{{- if not (and .Values.dev.allowLoopbackNoSignin $isLoopback) -}}
{{- fail "vesper-control-plane: VESPER_NO_SIGNIN (dev.noSignin=true) is refused unless dev.allowLoopbackNoSignin=true AND publicUrl starts with http://localhost or http://127.0.0.1 (matches rust/crates/vesper-core/src/config.rs)" -}}
{{- end -}}
{{- end -}}
{{- if not (empty .Values.database.url) -}}
{{- fail "vesper-control-plane: plaintext database.url is forbidden; provide database.existingSecret instead" -}}
{{- end -}}
{{- if not (empty .Values.auth.secretsKey) -}}
{{- fail "vesper-control-plane: plaintext auth.secretsKey is forbidden; provide auth.existingSecret instead" -}}
{{- end -}}
{{- if not (empty .Values.postgresql.auth.password) -}}
{{- fail "vesper-control-plane: plaintext postgresql.auth.password is forbidden; provide postgresql.auth.existingSecret instead" -}}
{{- end -}}
{{- range .Values.config.extraEnv -}}
{{- if and (has .name (list "DATABASE_URL" "SECRETS_KEY" "POSTGRES_PASSWORD" "DESIGN_WORKER_TOKEN")) (not (empty .value)) -}}
{{- fail (printf "vesper-control-plane: plaintext secret %s in config.extraEnv is forbidden; use existingSecret / secretKeyRef" .name) -}}
{{- end -}}
{{- end -}}
{{- if and (empty .Values.database.existingSecret) (not .Values.postgresql.enabled) -}}
{{- fail "vesper-control-plane: either database.existingSecret (external Postgres) or postgresql.enabled=true (bundled Postgres) must be configured" -}}
{{- end -}}
{{- if and .Values.auth.requireSecretsKey (empty .Values.auth.existingSecret) -}}
{{- fail "vesper-control-plane: auth.existingSecret must be set when auth.requireSecretsKey=true (32-byte base64 SECRETS_KEY)" -}}
{{- end -}}
{{- if not (has .Values.migrations.mode (list "auto" "hook" "initContainer")) -}}
{{- fail "vesper-control-plane: migrations.mode must be 'initContainer', 'hook', or 'auto'" -}}
{{- end -}}
{{- if and .Values.migrations.enabled (eq .Values.migrations.mode "hook") -}}
{{- if .Values.postgresql.enabled -}}
{{- fail "vesper-control-plane: migrations.mode='hook' cannot be used with postgresql.enabled=true because Helm pre-install hooks run before in-chart Secret and StatefulSet resources exist; use migrations.mode='initContainer'" -}}
{{- end -}}
{{- if and .Values.serviceAccount.create (empty .Values.migrations.serviceAccountName) -}}
{{- fail "vesper-control-plane: migrations.mode='hook' cannot reference a chart-created ServiceAccount on fresh install because Helm pre-install hooks run before ServiceAccounts are created; use migrations.mode='initContainer', set serviceAccount.create=false, or provide a pre-existing migrations.serviceAccountName" -}}
{{- end -}}
{{- end -}}
{{- end -}}

{{/*
Shared environment variables for `vesper serve` and `vesper migrate`.
Matches `Config::from_lookup` in `rust/crates/vesper-core/src/config.rs`.
*/}}
{{- define "vesper-control-plane.commonEnv" -}}
- name: API_ADDR
  value: {{ .Values.config.apiAddr | default ":8000" | quote }}
- name: PUBLIC_URL
  value: {{ .Values.publicUrl | quote }}
{{- if .Values.webUrl }}
- name: WEB_URL
  value: {{ .Values.webUrl | quote }}
{{- end }}
- name: DATABASE_URL
  valueFrom:
    secretKeyRef:
      name: {{ include "vesper-control-plane.databaseSecretName" . }}
      key: {{ include "vesper-control-plane.databaseSecretKey" . }}
{{- if .Values.auth.existingSecret }}
- name: SECRETS_KEY
  valueFrom:
    secretKeyRef:
      name: {{ .Values.auth.existingSecret }}
      key: {{ .Values.auth.secretsKeyKey }}
{{- end }}
- name: BLOB_DIR
  value: {{ .Values.persistence.mountPath | quote }}
- name: SEARCH_INDEX_DIR
  value: {{ include "vesper-control-plane.searchIndexDir" . | quote }}
- name: BLOB_BUCKETS
  value: {{ .Values.config.blobBuckets | default "artifacts,run-logs" | quote }}
- name: BLOB_ARTIFACT_BUCKET
  value: {{ .Values.config.blobArtifactBucket | default "artifacts" | quote }}
- name: VESPER_VERSION
  value: {{ default .Chart.AppVersion .Values.image.tag | quote }}
- name: SEED
  value: {{ ternary "true" "false" .Values.config.seed | quote }}
- name: LOCAL_USER_NAME
  value: {{ .Values.config.localUserName | default "Local user" | quote }}
- name: LOCAL_USER_EMAIL
  value: {{ .Values.config.localUserEmail | default "me@localhost" | quote }}
- name: PR_SYNC_INTERVAL_S
  value: {{ int .Values.config.prSyncIntervalSecs | quote }}
- name: MEMORY_CONSOLIDATE_INTERVAL_S
  value: {{ int .Values.config.memoryConsolidateIntervalSecs | quote }}
- name: ROLLOVER_CONTEXT_TOKENS
  value: {{ int .Values.config.rolloverContextTokens | quote }}
{{- if .Values.dev.noSignin }}
- name: VESPER_NO_SIGNIN
  value: "1"
{{- end }}
- name: TMPDIR
  value: "/tmp"
{{- with .Values.config.extraEnv }}
{{- toYaml . | nindent 0 }}
{{- end }}
{{- end }}
