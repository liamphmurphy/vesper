-- +goose Up
-- Standalone Dev Workspaces have been retired in favor of unified Desktop VMs
-- (Terminal + lazy Wayland GUI modes).
DROP TRIGGER IF EXISTS work_notify ON public.dev_workspaces;
DROP TABLE IF EXISTS public.dev_workspaces;

-- +goose Down
CREATE TABLE IF NOT EXISTS public.dev_workspaces (
    workspace_id uuid PRIMARY KEY REFERENCES public.workspaces(id) ON DELETE CASCADE,
    user_id uuid NOT NULL REFERENCES public.users(id),
    enabled boolean NOT NULL DEFAULT false,
    nix_mode text NOT NULL DEFAULT 'flakes',
    repos jsonb NOT NULL DEFAULT '[]'::jsonb,
    state text NOT NULL DEFAULT 'stopped',
    action text,
    step text,
    error text,
    port integer,
    runner_id text,
    stack text,
    arch text,
    updated_at timestamptz NOT NULL DEFAULT now(),
    custom_zshrc text,
    custom_tmux_conf text,
    tmux_prefix text NOT NULL DEFAULT 'C-b',
    extra_packages jsonb NOT NULL DEFAULT '[]'::jsonb,
    target_repo text,
    target_branch text,
    target_pr_number integer,
    custom_gitconfig text
);
