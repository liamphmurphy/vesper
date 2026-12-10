-- +goose Up
-- Deep Reader annotations, reading progress, and FSRS-5 active retention flashcards & review logs.

CREATE TABLE reader_annotations (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  workspace_id uuid NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  user_id uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  source_kind text NOT NULL CHECK (source_kind IN ('pdf', 'web', 'video', 'page')),
  source_id text NOT NULL,
  source_title text NOT NULL DEFAULT '',
  source_url text NOT NULL DEFAULT '',
  quote text NOT NULL,
  note text NOT NULL DEFAULT '',
  color text NOT NULL DEFAULT 'yellow' CHECK (color IN ('yellow', 'green', 'blue', 'pink', 'purple')),
  locator jsonb NOT NULL DEFAULT '{}'::jsonb,
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX reader_annotations_source_idx
  ON reader_annotations (workspace_id, user_id, source_kind, source_id, created_at DESC);

CREATE TABLE reader_progress (
  workspace_id uuid NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  user_id uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  source_kind text NOT NULL CHECK (source_kind IN ('pdf', 'web', 'video', 'page')),
  source_id text NOT NULL,
  position jsonb NOT NULL DEFAULT '{}'::jsonb,
  percent double precision NOT NULL DEFAULT 0,
  updated_at timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (workspace_id, user_id, source_kind, source_id)
);

CREATE TABLE retention_cards (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  workspace_id uuid NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  user_id uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  deck text NOT NULL DEFAULT 'General',
  front text NOT NULL,
  back text NOT NULL,
  hint text NOT NULL DEFAULT '',
  tags text[] NOT NULL DEFAULT '{}',
  source_kind text NOT NULL DEFAULT '',
  source_id text NOT NULL DEFAULT '',
  source_title text NOT NULL DEFAULT '',
  annotation_id uuid REFERENCES reader_annotations(id) ON DELETE SET NULL,
  course_id uuid REFERENCES learning_courses(id) ON DELETE SET NULL,
  lesson_key text NOT NULL DEFAULT '',
  state text NOT NULL DEFAULT 'new' CHECK (state IN ('new', 'learning', 'review', 'relearning')),
  stability double precision NOT NULL DEFAULT 0,
  difficulty double precision NOT NULL DEFAULT 0,
  elapsed_days double precision NOT NULL DEFAULT 0,
  scheduled_days double precision NOT NULL DEFAULT 0,
  reps integer NOT NULL DEFAULT 0,
  lapses integer NOT NULL DEFAULT 0,
  due_at timestamptz NOT NULL DEFAULT now(),
  last_review_at timestamptz,
  suspended boolean NOT NULL DEFAULT false,
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX retention_cards_due_idx
  ON retention_cards (workspace_id, user_id, suspended, due_at);

CREATE INDEX retention_cards_deck_idx
  ON retention_cards (workspace_id, user_id, deck);

CREATE TABLE retention_review_logs (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  card_id uuid NOT NULL REFERENCES retention_cards(id) ON DELETE CASCADE,
  workspace_id uuid NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  user_id uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  rating smallint NOT NULL CHECK (rating BETWEEN 1 AND 4),
  state_before text NOT NULL,
  state_after text NOT NULL,
  stability_before double precision NOT NULL,
  stability_after double precision NOT NULL,
  difficulty_before double precision NOT NULL,
  difficulty_after double precision NOT NULL,
  elapsed_days double precision NOT NULL,
  scheduled_days double precision NOT NULL,
  duration_ms integer NOT NULL DEFAULT 0,
  reviewed_at timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX retention_review_logs_user_idx
  ON retention_review_logs (workspace_id, user_id, reviewed_at DESC);

-- +goose Down
DROP TABLE retention_review_logs;
DROP TABLE retention_cards;
DROP TABLE reader_progress;
DROP TABLE reader_annotations;
