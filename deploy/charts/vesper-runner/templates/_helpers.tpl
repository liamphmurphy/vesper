{{/*
Expand the name of the chart.
*/}}
{{- define "vesper-runner.name" -}}
{{- default .Chart.Name .Values.nameOverride | trunc 63 | trimSuffix "-" }}
{{- end }}

{{/*
Create a default fully qualified app name.
*/}}
{{- define "vesper-runner.fullname" -}}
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
{{- define "vesper-runner.chart" -}}
{{- printf "%s-%s" .Chart.Name .Chart.Version | replace "+" "_" | trunc 63 | trimSuffix "-" }}
{{- end }}

{{/*
Common labels.
*/}}
{{- define "vesper-runner.labels" -}}
helm.sh/chart: {{ include "vesper-runner.chart" . }}
{{ include "vesper-runner.selectorLabels" . }}
{{- if .Chart.AppVersion }}
app.kubernetes.io/version: {{ .Chart.AppVersion | quote }}
{{- end }}
app.kubernetes.io/component: runner
app.kubernetes.io/managed-by: {{ .Release.Service }}
{{- end }}

{{/*
Selector labels.
*/}}
{{- define "vesper-runner.selectorLabels" -}}
app.kubernetes.io/name: {{ include "vesper-runner.name" . }}
app.kubernetes.io/instance: {{ .Release.Name }}
{{- end }}

{{/*
Container image reference.
*/}}
{{- define "vesper-runner.image" -}}
{{- $tag := default .Chart.AppVersion .Values.image.tag }}
{{- printf "%s:%s" .Values.image.repository $tag }}
{{- end }}

{{/*
Name of the ServiceAccount to use.
*/}}
{{- define "vesper-runner.serviceAccountName" -}}
{{- if .Values.serviceAccount.create }}
{{- default (include "vesper-runner.fullname" .) .Values.serviceAccount.name }}
{{- else }}
{{- default "default" .Values.serviceAccount.name }}
{{- end }}
{{- end }}

{{/*
Resolved RUNNER_BACKEND value from runner.profile:
  - "bwrap" -> "bwrap"
  - "host"  -> "host"
  - "fake"  -> "fake"
  - "kvm"   -> "microvm" (standalone `vesper runner` cannot run microVMs yet)
*/}}
{{- define "vesper-runner.backend" -}}
{{- if eq .Values.runner.profile "kvm" -}}
microvm
{{- else if eq .Values.runner.profile "bwrap" -}}
bwrap
{{- else if eq .Values.runner.profile "host" -}}
host
{{- else if eq .Values.runner.profile "fake" -}}
fake
{{- else -}}
{{- fail (printf "vesper-runner: unsupported runner.profile %q (expected 'bwrap', 'host', 'fake', or 'kvm')" .Values.runner.profile) -}}
{{- end -}}
{{- end }}

{{/*
Fail-fast Zero-DB / Zero-Blob / Zero-Secret Plane 2 isolation guards.
*/}}
{{- define "vesper-runner.validate" -}}
{{- if lt (int .Values.replicaCount) 1 -}}
{{- fail "vesper-runner: replicaCount must be >= 1" -}}
{{- end -}}
{{- if not (has .Values.runner.profile (list "bwrap" "host" "fake" "kvm")) -}}
{{- fail "vesper-runner: runner.profile must be 'bwrap', 'host', 'fake', or 'kvm'" -}}
{{- end -}}
{{- if empty .Values.controlPlane.serverUrl -}}
{{- fail "vesper-runner: controlPlane.serverUrl must be set to the Control Plane origin" -}}
{{- end -}}
{{- if not (empty .Values.enrollment.enrollToken) -}}
{{- fail "vesper-runner: plaintext enrollment.enrollToken is forbidden; provide enrollment.existingSecret instead" -}}
{{- end -}}
{{- if not (empty .Values.enrollment.nodeToken) -}}
{{- fail "vesper-runner: plaintext enrollment.nodeToken is forbidden; provide enrollment.nodeKeySecret instead" -}}
{{- end -}}
{{- if and .Values.enrollment.requireSecret (empty .Values.enrollment.existingSecret) (empty .Values.enrollment.nodeKeySecret) -}}
{{- fail "vesper-runner: either enrollment.existingSecret (RUNNER_ENROLL_TOKEN_FILE) or enrollment.nodeKeySecret (pre-provisioned node.key) must be set when enrollment.requireSecret=true" -}}
{{- end -}}
{{- if and (not (empty .Values.runner.kvm.kernelUrl)) (not (regexMatch "^[0-9a-fA-F]{64}$" .Values.runner.kvm.kernelSha256)) -}}
{{- fail "vesper-runner: runner.kvm.kernelSha256 (64 hex chars) is required when runner.kvm.kernelUrl is set" -}}
{{- end -}}
{{- if and (not (empty .Values.runner.kvm.rootfsUrl)) (not (regexMatch "^[0-9a-fA-F]{64}$" .Values.runner.kvm.rootfsSha256)) -}}
{{- fail "vesper-runner: runner.kvm.rootfsSha256 (64 hex chars) is required when runner.kvm.rootfsUrl is set" -}}
{{- end -}}
{{- if ge (int .Values.lifecycle.drainTimeoutSeconds) (int .Values.lifecycle.terminationGracePeriodSeconds) -}}
{{- fail "vesper-runner: lifecycle.drainTimeoutSeconds must be strictly less than lifecycle.terminationGracePeriodSeconds so SIGTERM cleanup completes cleanly" -}}
{{- end -}}
{{- range .Values.runner.extraEnv -}}
{{- if has .name (list "DATABASE_URL" "BLOB_DIR" "SECRETS_KEY") -}}
{{- fail (printf "vesper-runner: %s is strictly forbidden on Plane 2 Zero-DB compute runner pods" .name) -}}
{{- end -}}
{{- if and (has .name (list "RUNNER_ENROLL_TOKEN" "RUNNER_NODE_TOKEN")) (not (empty .value)) -}}
{{- fail (printf "vesper-runner: plaintext %s in runner.extraEnv is forbidden; use enrollment.existingSecret or enrollment.nodeKeySecret" .name) -}}
{{- end -}}
{{- end -}}
{{- end -}}

{{/*
Merged container resources injecting the configurable KVM device plugin resource
(e.g. `devices.kubevirt.io/kvm: 1` or `squat.ai/kvm: 1`) when `runner.profile == "kvm"`.
*/}}
{{- define "vesper-runner.containerResources" -}}
{{- $reqs := deepCopy (default dict .Values.resources.requests) -}}
{{- $lims := deepCopy (default dict .Values.resources.limits) -}}
{{- if eq .Values.runner.profile "kvm" -}}
{{- $_ := set $reqs .Values.runner.kvm.devicePluginResource (int .Values.runner.kvm.deviceCount) -}}
{{- $_ := set $lims .Values.runner.kvm.devicePluginResource (int .Values.runner.kvm.deviceCount) -}}
{{- end -}}
requests:
  {{- toYaml $reqs | nindent 2 }}
limits:
  {{- toYaml $lims | nindent 2 }}
{{- end }}

{{/*
Environment variables for Zero-DB `vesper-runner` pods.
Never emits DATABASE_URL, BLOB_DIR, or SECRETS_KEY.
*/}}
{{- define "vesper-runner.env" -}}
- name: RUNNER_SERVER_URL
  value: {{ .Values.controlPlane.serverUrl | quote }}
- name: RUNNER_BACKEND
  value: {{ include "vesper-runner.backend" . | quote }}
- name: RUNNER_DATA_DIR
  value: {{ .Values.runner.dataDir | quote }}
- name: RUNNER_MAX_CONCURRENT
  value: {{ int .Values.runner.slots | quote }}
- name: RUNNER_AC_ONLY
  value: {{ ternary "true" "false" .Values.runner.acOnly | quote }}
- name: RUNNER_NODE_ID
  valueFrom:
    fieldRef:
      fieldPath: metadata.name
- name: RUNNER_NODE_NAME
  valueFrom:
    fieldRef:
      fieldPath: metadata.name
{{- if .Values.enrollment.existingSecret }}
- name: RUNNER_ENROLL_TOKEN_FILE
  value: "/var/run/secrets/vesper/enroll-token"
{{- end }}
{{- if and (eq .Values.runner.profile "kvm") .Values.runner.kvm.kernelUrl }}
- name: RUNNER_KERNEL_URL
  value: {{ .Values.runner.kvm.kernelUrl | quote }}
- name: RUNNER_KERNEL_SHA256
  value: {{ .Values.runner.kvm.kernelSha256 | quote }}
{{- end }}
{{- if and (eq .Values.runner.profile "kvm") .Values.runner.kvm.rootfsUrl }}
- name: RUNNER_ROOTFS_URL
  value: {{ .Values.runner.kvm.rootfsUrl | quote }}
- name: RUNNER_ROOTFS_SHA256
  value: {{ .Values.runner.kvm.rootfsSha256 | quote }}
{{- end }}
- name: HOME
  value: {{ .Values.runner.dataDir | quote }}
- name: TMPDIR
  value: "/tmp"
{{- with .Values.runner.extraEnv }}
{{- toYaml . | nindent 0 }}
{{- end }}
{{- end }}
