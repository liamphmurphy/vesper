-- +goose Up
-- Bot-Free Local Meeting & Audio Recorder: recordings, transcripts, summaries,
-- action items, and Knowledge page export links.

CREATE TABLE meeting_recordings (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  workspace_id uuid NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  user_id uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  space_id uuid REFERENCES chat_spaces(id) ON DELETE SET NULL,
  title text NOT NULL,
  source_kind text NOT NULL DEFAULT 'meeting' CHECK (source_kind IN ('meeting', 'voice_memo', 'session')),
  status text NOT NULL DEFAULT 'recording' CHECK (status IN ('recording', 'transcribing', 'ready', 'failed')),
  duration_ms bigint NOT NULL DEFAULT 0,
  audio_blob_key text NOT NULL DEFAULT '',
  audio_mime text NOT NULL DEFAULT '',
  audio_size bigint NOT NULL DEFAULT 0,
  has_system_audio boolean NOT NULL DEFAULT false,
  transcript_text text NOT NULL DEFAULT '',
  segments_json jsonb NOT NULL DEFAULT '[]'::jsonb,
  summary_md text NOT NULL DEFAULT '',
  action_items_json jsonb NOT NULL DEFAULT '[]'::jsonb,
  knowledge_page_path text NOT NULL DEFAULT '',
  calendar_event_id uuid,
  started_at timestamptz NOT NULL DEFAULT now(),
  ended_at timestamptz,
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX meeting_recordings_ws_user_started_idx
  ON meeting_recordings (workspace_id, user_id, started_at DESC);

CREATE INDEX meeting_recordings_search_idx
  ON meeting_recordings
  USING GIN (to_tsvector('english', title || ' ' || transcript_text || ' ' || summary_md));

-- +goose Down
DROP TABLE meeting_recordings;
