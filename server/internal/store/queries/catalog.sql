-- name: CreateAgent :one
INSERT INTO agents (workspace_id, name, handle, color_index, role, specialty, model, status, kind)
VALUES ($1, $2, $3, $4, $5, $6, $7, $8, coalesce(sqlc.narg(kind), 'main')) RETURNING *;

-- name: ListAgents :many
-- The roster of agents that work on tickets; the Personal Assistant isn't one.
SELECT * FROM agents WHERE workspace_id = $1 AND archived_at IS NULL AND kind <> 'assistant' ORDER BY color_index, name;

-- name: ListAllAgents :many
-- Includes archived agents, for naming them in history.
SELECT * FROM agents WHERE workspace_id = $1 ORDER BY color_index, name;

-- name: GetAgent :one
SELECT * FROM agents WHERE id = $1 AND workspace_id = $2;

-- name: GetUser :one
SELECT * FROM users WHERE id = $1 AND workspace_id = $2;
