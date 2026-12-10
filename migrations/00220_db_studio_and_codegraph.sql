-- +goose Up
-- Native Database Studio (Postgres + SQLite + Custom Apps) & Visual CodeGraph Explorer:
-- encrypted saved database connections, reusable SQL queries, and machine-local watched
-- repository roots for interactive CodeGraph architecture/blast-radius analysis.

CREATE TABLE db_studio_connections (
  id                uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  workspace_id      uuid NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  user_id           uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  name              text NOT NULL,
  driver            text NOT NULL CHECK (driver IN ('postgres', 'sqlite')),
  host_label        text NOT NULL DEFAULT '',
  database_name     text NOT NULL DEFAULT '',
  read_only_default boolean NOT NULL DEFAULT true,
  dsn_nonce         bytea,
  dsn_ciphertext    bytea,
  sqlite_path       text NOT NULL DEFAULT '',
  color             text NOT NULL DEFAULT '#0ea5e9',
  last_connected_at timestamptz,
  last_error        text NOT NULL DEFAULT '',
  created_at        timestamptz NOT NULL DEFAULT now(),
  updated_at        timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX db_studio_connections_ws_user_idx
  ON db_studio_connections (workspace_id, user_id, name ASC);

CREATE TABLE db_studio_saved_queries (
  id             uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  workspace_id   uuid NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  user_id        uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  connection_key text NOT NULL,
  title          text NOT NULL,
  description    text NOT NULL DEFAULT '',
  sql_text       text NOT NULL,
  last_run_ms    integer NOT NULL DEFAULT 0,
  last_row_count integer NOT NULL DEFAULT 0,
  created_at     timestamptz NOT NULL DEFAULT now(),
  updated_at     timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX db_studio_saved_queries_ws_conn_idx
  ON db_studio_saved_queries (workspace_id, user_id, connection_key, updated_at DESC);

CREATE TABLE codegraph_watched_repos (
  id              uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  workspace_id    uuid NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  user_id         uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  name            text NOT NULL,
  local_path      text NOT NULL,
  default_branch  text NOT NULL DEFAULT 'main',
  last_commit     text NOT NULL DEFAULT '',
  last_indexed_at timestamptz,
  created_at      timestamptz NOT NULL DEFAULT now(),
  updated_at      timestamptz NOT NULL DEFAULT now(),
  UNIQUE (workspace_id, user_id, local_path)
);

CREATE INDEX codegraph_watched_repos_ws_user_idx
  ON codegraph_watched_repos (workspace_id, user_id, name ASC);

-- +goose Down
DROP TABLE IF EXISTS codegraph_watched_repos;
DROP TABLE IF EXISTS db_studio_saved_queries;
DROP TABLE IF EXISTS db_studio_connections;
