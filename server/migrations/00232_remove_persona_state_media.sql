-- +goose Up
-- Remove animated video state loops and their per-persona settings.
-- The matting / background removal pipeline (internal/media/looppack and
-- vesper-matte) and the Gemini API provider stay in place.
DROP TABLE IF EXISTS persona_state_media;

ALTER TABLE personas
  DROP COLUMN IF EXISTS state_media_enabled,
  DROP COLUMN IF EXISTS loop_seconds,
  DROP COLUMN IF EXISTS reveal_pace;

-- +goose Down
ALTER TABLE personas ADD COLUMN IF NOT EXISTS reveal_pace text NOT NULL DEFAULT 'auto'
  CHECK (reveal_pace IN ('auto', 'off', 'relaxed', 'natural', 'deliberate'));

ALTER TABLE personas ADD COLUMN IF NOT EXISTS loop_seconds integer NOT NULL DEFAULT 8
  CHECK (loop_seconds BETWEEN 4 AND 10);

ALTER TABLE personas ADD COLUMN IF NOT EXISTS state_media_enabled boolean NOT NULL DEFAULT true;

CREATE TABLE IF NOT EXISTS persona_state_media (
  persona_id     uuid NOT NULL REFERENCES personas(id) ON DELETE CASCADE,
  state          text NOT NULL CHECK (state IN ('idle', 'thinking', 'reading', 'coding', 'creating', 'needs_you', 'talking', 'complete')),
  status         text NOT NULL DEFAULT 'queued' CHECK (status IN ('queued', 'running', 'ready', 'failed')),
  job_id         uuid NOT NULL,
  percent        integer NOT NULL DEFAULT 0 CHECK (percent BETWEEN 0 AND 100),
  stage_note     text NOT NULL DEFAULT '' CHECK (length(stage_note) <= 300),
  prompt         text NOT NULL DEFAULT '' CHECK (length(prompt) <= 4000),
  tweak          text NOT NULL DEFAULT '' CHECK (length(tweak) <= 1000),
  provider_id    text NOT NULL DEFAULT '',
  model          text NOT NULL DEFAULT '',
  interaction_id text,
  backend        text NOT NULL DEFAULT '',
  blob_key       text,
  content_type   text,
  head_key       text,
  width          integer,
  height         integer,
  frames         integer,
  duration_ms    integer,
  size_bytes     bigint,
  error          text CHECK (length(error) <= 2000),
  error_kind     text,
  created_at     timestamptz NOT NULL DEFAULT now(),
  updated_at     timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (persona_id, state),
  CONSTRAINT persona_state_media_blob CHECK ((blob_key IS NULL) = (content_type IS NULL)),
  CONSTRAINT persona_state_media_ready CHECK (status <> 'ready' OR blob_key IS NOT NULL),
  CONSTRAINT persona_state_media_error CHECK ((error IS NOT NULL) = (status = 'failed'))
);
