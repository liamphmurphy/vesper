-- +goose Up
-- Dynamic microVM dependency and runtime capability approvals, per-persona
-- microVM dependency policies, workspace nixpkgs pinning & approved toolbox,
-- chat-scoped runtime grants, and runner cache telemetry/maintenance jobs.

ALTER TABLE personas
  ADD COLUMN vm_deps jsonb NOT NULL DEFAULT '{}'::jsonb;

ALTER TABLE workspaces
  ADD COLUMN vm_deps_config jsonb NOT NULL DEFAULT '{}'::jsonb;

ALTER TABLE runners
  ADD COLUMN cache_stats jsonb NOT NULL DEFAULT '{}'::jsonb;

CREATE TABLE vm_dependency_requests (
  id             uuid PRIMARY KEY DEFAULT uuid_v7(),
  workspace_id   uuid NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  user_id        uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  chat_id        uuid NOT NULL REFERENCES chat_sessions(id) ON DELETE CASCADE,
  run_id         uuid REFERENCES runs(id) ON DELETE SET NULL,
  persona_id     uuid REFERENCES personas(id) ON DELETE SET NULL,
  kind           text NOT NULL CHECK (kind IN ('nix_packages', 'capability')),
  packages       text[] NOT NULL DEFAULT '{}',
  capability     text NOT NULL DEFAULT '' CHECK (capability IN ('', 'vm:docker', 'vm:unfree', 'vm:mac')),
  flake_ref      text NOT NULL DEFAULT '',
  repo_key       text NOT NULL DEFAULT '',
  reason         text NOT NULL DEFAULT '' CHECK (length(reason) <= 500),
  state          text NOT NULL DEFAULT 'pending'
    CHECK (state IN ('pending', 'approved', 'installing', 'installed', 'denied', 'failed', 'expired')),
  decision_scope text NOT NULL DEFAULT ''
    CHECK (decision_scope IN ('', 'once', 'repo', 'always', 'chat', 'persona', 'auto', 'toolbox', 'deny')),
  progress       jsonb NOT NULL DEFAULT '{}'::jsonb,
  created_at     timestamptz NOT NULL DEFAULT now(),
  decided_at     timestamptz,
  completed_at   timestamptz
);

CREATE INDEX vm_dependency_requests_chat ON vm_dependency_requests (chat_id, created_at DESC);
CREATE INDEX vm_dependency_requests_pending ON vm_dependency_requests (chat_id) WHERE state = 'pending';
CREATE INDEX vm_dependency_requests_approved ON vm_dependency_requests (created_at, id) WHERE state = 'approved';

CREATE TRIGGER realtime_change_ins
  AFTER INSERT ON public.vm_dependency_requests
  REFERENCING NEW TABLE AS new_rows
  FOR EACH STATEMENT EXECUTE FUNCTION public.notify_entity_change('approval.updated', 'id');
CREATE TRIGGER realtime_change_upd
  AFTER UPDATE ON public.vm_dependency_requests
  REFERENCING NEW TABLE AS new_rows
  FOR EACH STATEMENT EXECUTE FUNCTION public.notify_entity_change('approval.updated', 'id');
CREATE TRIGGER realtime_change_del
  AFTER DELETE ON public.vm_dependency_requests
  REFERENCING OLD TABLE AS old_rows
  FOR EACH STATEMENT EXECUTE FUNCTION public.notify_entity_change('approval.updated', 'id');

CREATE TRIGGER chat_change_ins
  AFTER INSERT ON public.vm_dependency_requests
  REFERENCING NEW TABLE AS new_rows
  FOR EACH STATEMENT EXECUTE FUNCTION public.notify_entity_change('chat.updated', 'chat_id');
CREATE TRIGGER chat_change_upd
  AFTER UPDATE ON public.vm_dependency_requests
  REFERENCING NEW TABLE AS new_rows
  FOR EACH STATEMENT EXECUTE FUNCTION public.notify_entity_change('chat.updated', 'chat_id');

CREATE TRIGGER work_notify
  AFTER INSERT OR UPDATE ON public.vm_dependency_requests
  FOR EACH ROW WHEN (NEW.state = 'approved')
  EXECUTE FUNCTION public.notify_work('vm_dependency_request');

CREATE TABLE chat_vm_grants (
  chat_id    uuid NOT NULL REFERENCES chat_sessions(id) ON DELETE CASCADE,
  kind       text NOT NULL CHECK (kind IN ('nix_package', 'capability')),
  value      text NOT NULL CHECK (length(btrim(value)) > 0 AND length(value) <= 128),
  scope      text NOT NULL DEFAULT 'chat',
  granted_at timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (chat_id, kind, value)
);

CREATE INDEX chat_vm_grants_chat ON chat_vm_grants (chat_id, kind, value);

CREATE TRIGGER chat_change_ins
  AFTER INSERT ON public.chat_vm_grants
  REFERENCING NEW TABLE AS new_rows
  FOR EACH STATEMENT EXECUTE FUNCTION public.notify_entity_change('chat.updated', 'chat_id');
CREATE TRIGGER chat_change_del
  AFTER DELETE ON public.chat_vm_grants
  REFERENCING OLD TABLE AS old_rows
  FOR EACH STATEMENT EXECUTE FUNCTION public.notify_entity_change('chat.updated', 'chat_id');

-- Ephemeral runner-claimed maintenance jobs (prewarm_package, prune_cache).
-- Excluded from instance export/import in server/internal/transfer/schema.go.
CREATE TABLE runner_cache_jobs (
  id           uuid PRIMARY KEY DEFAULT uuid_v7(),
  workspace_id uuid NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  op           text NOT NULL CHECK (op IN ('prewarm_package', 'prune_cache')),
  target       text NOT NULL DEFAULT '',
  flake_ref    text NOT NULL DEFAULT '',
  status       text NOT NULL DEFAULT 'queued'
    CHECK (status IN ('queued', 'running', 'completed', 'failed')),
  result       jsonb NOT NULL DEFAULT '{}'::jsonb,
  error        text NOT NULL DEFAULT '',
  created_at   timestamptz NOT NULL DEFAULT now(),
  completed_at timestamptz
);

CREATE INDEX runner_cache_jobs_queued ON runner_cache_jobs (created_at, id) WHERE status = 'queued';

CREATE TRIGGER work_notify
  AFTER INSERT OR UPDATE ON public.runner_cache_jobs
  FOR EACH ROW WHEN (NEW.status = 'queued')
  EXECUTE FUNCTION public.notify_work('runner_cache_job');

-- +goose Down
DROP TABLE IF EXISTS runner_cache_jobs;
DROP TABLE IF EXISTS chat_vm_grants;
DROP TABLE IF EXISTS vm_dependency_requests;
ALTER TABLE runners DROP COLUMN IF EXISTS cache_stats;
ALTER TABLE workspaces DROP COLUMN IF EXISTS vm_deps_config;
ALTER TABLE personas DROP COLUMN IF EXISTS vm_deps;
