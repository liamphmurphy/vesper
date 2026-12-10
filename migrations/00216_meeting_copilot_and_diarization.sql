-- +goose Up
-- Live Meeting Co-Pilot (private Granola-style scratchpad, persisted Context Fabric whisperer
-- hints, calendar attendee binding) and on-device speaker diarization voiceprints.

ALTER TABLE meeting_recordings
  ADD COLUMN IF NOT EXISTS notes_md text NOT NULL DEFAULT '',
  ADD COLUMN IF NOT EXISTS copilot_context_json jsonb NOT NULL DEFAULT '[]'::jsonb,
  ADD COLUMN IF NOT EXISTS attendees_json jsonb NOT NULL DEFAULT '[]'::jsonb,
  ADD COLUMN IF NOT EXISTS diarization_status text NOT NULL DEFAULT 'none'
    CHECK (diarization_status IN ('none', 'live', 'matched', 'manual')),
  ADD COLUMN IF NOT EXISTS speaker_map_json jsonb NOT NULL DEFAULT '{}'::jsonb,
  ADD COLUMN IF NOT EXISTS auto_detected boolean NOT NULL DEFAULT false;

-- Durable user speaker voiceprints for local acoustic speaker clustering & attendee matching.
CREATE TABLE speaker_voiceprints (
  id             uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  workspace_id   uuid NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  user_id        uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  speaker_name   text NOT NULL CHECK (length(btrim(speaker_name)) BETWEEN 1 AND 120),
  email          text NOT NULL DEFAULT '',
  embedding_json jsonb NOT NULL DEFAULT '[]'::jsonb,
  sample_count   integer NOT NULL DEFAULT 1 CHECK (sample_count >= 1),
  created_at     timestamptz NOT NULL DEFAULT now(),
  updated_at     timestamptz NOT NULL DEFAULT now(),
  UNIQUE (workspace_id, user_id, speaker_name)
);

CREATE INDEX speaker_voiceprints_ws_user_idx
  ON speaker_voiceprints (workspace_id, user_id, updated_at DESC);

-- +goose Down
DROP TABLE IF EXISTS speaker_voiceprints;

ALTER TABLE meeting_recordings
  DROP COLUMN IF EXISTS auto_detected,
  DROP COLUMN IF EXISTS speaker_map_json,
  DROP COLUMN IF EXISTS diarization_status,
  DROP COLUMN IF EXISTS attendees_json,
  DROP COLUMN IF EXISTS copilot_context_json,
  DROP COLUMN IF EXISTS notes_md;
