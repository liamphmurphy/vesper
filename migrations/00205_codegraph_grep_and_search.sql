-- +goose Up
-- Extend ephemeral codegraph_queries op enum to support symbol-enriched grep
-- and hybrid lexical+semantic code search.
ALTER TABLE codegraph_queries
  DROP CONSTRAINT IF EXISTS codegraph_queries_op_check;
ALTER TABLE codegraph_queries
  ADD CONSTRAINT codegraph_queries_op_check
  CHECK (op IN ('symbols', 'definition', 'callers', 'grep', 'search'));

-- +goose Down
DELETE FROM codegraph_queries WHERE op IN ('grep', 'search');
ALTER TABLE codegraph_queries
  DROP CONSTRAINT IF EXISTS codegraph_queries_op_check;
ALTER TABLE codegraph_queries
  ADD CONSTRAINT codegraph_queries_op_check
  CHECK (op IN ('symbols', 'definition', 'callers'));
