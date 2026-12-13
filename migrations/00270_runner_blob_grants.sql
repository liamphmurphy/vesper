-- +goose Up
-- Read grants for the runner CAS blob API (`/api/v1/runner-nodes/blobs/{sha256}`).
-- A row records that a blob was uploaded under a run token (run_id set) or a
-- run-less agent token (run_id NULL), so that caller can read it back while
-- other runs and workspaces get 404. Runner-node (`vrn_`) uploads are scoped
-- to the node's in-memory turn leases instead and are not recorded here.

CREATE TABLE runner_blob_grants (
    workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    run_id       UUID REFERENCES runs(id) ON DELETE CASCADE,
    sha256       TEXT NOT NULL CHECK (sha256 ~ '^[0-9a-f]{64}$'),
    created_at   TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE UNIQUE INDEX runner_blob_grants_scope_sha_idx
    ON runner_blob_grants (workspace_id, run_id, sha256) NULLS NOT DISTINCT;

CREATE INDEX runner_blob_grants_run_sha_idx
    ON runner_blob_grants (run_id, sha256)
    WHERE run_id IS NOT NULL;

-- +goose Down
DROP INDEX IF EXISTS runner_blob_grants_run_sha_idx;
DROP INDEX IF EXISTS runner_blob_grants_scope_sha_idx;
DROP TABLE IF EXISTS runner_blob_grants;
