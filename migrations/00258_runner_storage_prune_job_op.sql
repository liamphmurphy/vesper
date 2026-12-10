-- +goose Up
ALTER TABLE runner_cache_jobs DROP CONSTRAINT IF EXISTS runner_cache_jobs_op_check;
ALTER TABLE runner_cache_jobs
  ADD CONSTRAINT runner_cache_jobs_op_check
  CHECK (op IN ('prewarm_package', 'prune_cache', 'prune_storage'));

-- +goose Down
ALTER TABLE runner_cache_jobs DROP CONSTRAINT IF EXISTS runner_cache_jobs_op_check;
ALTER TABLE runner_cache_jobs
  ADD CONSTRAINT runner_cache_jobs_op_check
  CHECK (op IN ('prewarm_package', 'prune_cache'));
