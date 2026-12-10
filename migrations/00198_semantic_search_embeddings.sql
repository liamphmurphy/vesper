-- +goose Up
-- Local private semantic search vector index: float16 embeddings computed
-- strictly on-device (Apple NaturalLanguage or pure-Go local embedder),
-- excluded from instance export and rebuilt incrementally by the local indexer.

CREATE TABLE semantic_embeddings (
  workspace_id   uuid NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  source_kind    text NOT NULL CHECK (source_kind IN ('page', 'memory', 'chat')),
  source_id      uuid NOT NULL,
  chunk_index    integer NOT NULL DEFAULT 0 CHECK (chunk_index >= 0),
  owner_user_id  uuid,
  audience       text NOT NULL DEFAULT '',
  persona_id     uuid,
  space_id       uuid,
  project_id     uuid,
  memory_type    text NOT NULL DEFAULT '',
  title          text NOT NULL DEFAULT '',
  path           text NOT NULL DEFAULT '',
  snippet        text NOT NULL DEFAULT '',
  content_hash   text NOT NULL,
  model          text NOT NULL,
  dim            integer NOT NULL CHECK (dim > 0),
  vector_f16     bytea NOT NULL,
  source_updated timestamptz NOT NULL DEFAULT now(),
  updated_at     timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (workspace_id, source_kind, source_id, chunk_index)
);

CREATE INDEX semantic_embeddings_ws_kind_idx
  ON semantic_embeddings (workspace_id, source_kind, source_id);

-- +goose Down
DROP TABLE IF EXISTS semantic_embeddings;
