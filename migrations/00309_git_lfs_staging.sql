-- +goose Up
-- Staged Git LFS object manifests on push_requests: populated during staging
-- when commits introduce new LFS pointer blobs, uploaded to GitHub's LFS Batch
-- API on push approval or auto-ship, and reaped from the `lfs-staging` blob
-- bucket on completion, decline, or expiry.

ALTER TABLE push_requests
  ADD COLUMN lfs_objects jsonb NOT NULL DEFAULT '[]'::jsonb;

-- +goose Down
ALTER TABLE push_requests
  DROP COLUMN IF EXISTS lfs_objects;
