-- +goose Up
-- Queue War Room deliberations for execution on real Vesper harnesses (Claude Code,
-- Codex, Antigravity, Local) and store per-session default + per-persona model specs.

ALTER TABLE war_room_sessions
  DROP CONSTRAINT IF EXISTS war_room_sessions_status_check;

ALTER TABLE war_room_sessions
  ADD CONSTRAINT war_room_sessions_status_check
  CHECK (status IN ('draft', 'queued', 'blind_running', 'red_team_running', 'synthesizing', 'ready', 'decided', 'failed'));

ALTER TABLE war_room_sessions
  ADD COLUMN IF NOT EXISTS default_model text NOT NULL DEFAULT '',
  ADD COLUMN IF NOT EXISTS persona_models_json jsonb NOT NULL DEFAULT '{}'::jsonb,
  ADD COLUMN IF NOT EXISTS requested_phase text NOT NULL DEFAULT '';

CREATE INDEX IF NOT EXISTS war_room_sessions_queued_idx
  ON war_room_sessions (updated_at ASC)
  WHERE status = 'queued';

DROP TRIGGER IF EXISTS work_notify ON public.war_room_sessions;
CREATE TRIGGER work_notify AFTER INSERT OR UPDATE ON public.war_room_sessions
  FOR EACH ROW WHEN (NEW.status = 'queued')
  EXECUTE FUNCTION public.notify_work('war_room');

-- +goose Down
DROP TRIGGER IF EXISTS work_notify ON public.war_room_sessions;
DROP INDEX IF EXISTS war_room_sessions_queued_idx;

ALTER TABLE war_room_sessions
  DROP COLUMN IF EXISTS requested_phase,
  DROP COLUMN IF EXISTS persona_models_json,
  DROP COLUMN IF EXISTS default_model;

ALTER TABLE war_room_sessions
  DROP CONSTRAINT IF EXISTS war_room_sessions_status_check;

ALTER TABLE war_room_sessions
  ADD CONSTRAINT war_room_sessions_status_check
  CHECK (status IN ('draft', 'blind_running', 'red_team_running', 'synthesizing', 'ready', 'decided', 'failed'));
