-- +goose Up
-- Native Chat integration for scheduled tasks:
-- 1. Any Space (personal or work-tracking) can own a scheduled task via space_id.
-- 2. Prompt tasks default to a persistent recurring chat thread (chat_id) with a fresh
--    harness context window per scheduled firing (fresh_context_per_run), unless
--    fresh_chat_per_run is opted into.
-- 3. Each scheduled run links to the exact trigger message in its chat so the transcript
--    can render a slim Run Divider and the Runs inspector can jump straight to it.
-- 4. Realtime change triggers publish scheduled.updated on lazyagents_changes so
--    desktop notifications, the Chat sidebar, and the Runs inspector refresh immediately.

ALTER TABLE public.scheduled_tasks
    ADD COLUMN space_id uuid REFERENCES public.chat_spaces(id) ON DELETE SET NULL,
    ADD COLUMN chat_id uuid REFERENCES public.chat_sessions(id) ON DELETE SET NULL,
    ADD COLUMN fresh_chat_per_run boolean NOT NULL DEFAULT false,
    ADD COLUMN fresh_context_per_run boolean NOT NULL DEFAULT true;

CREATE UNIQUE INDEX scheduled_tasks_chat_id_uidx
    ON public.scheduled_tasks (chat_id)
    WHERE chat_id IS NOT NULL;

CREATE INDEX scheduled_tasks_space_id_idx
    ON public.scheduled_tasks (space_id)
    WHERE space_id IS NOT NULL;

-- Backfill space_id for existing project-attached tasks when the task owner owns that space.
UPDATE public.scheduled_tasks t
SET space_id = p.space_id
FROM public.projects p
JOIN public.chat_spaces sp ON sp.id = p.space_id
WHERE t.project_id = p.id
  AND t.space_id IS NULL
  AND sp.workspace_id = t.workspace_id
  AND sp.user_id = t.user_id
  AND sp.app IS NULL;

ALTER TABLE public.scheduled_task_runs
    ADD COLUMN trigger_message_id uuid REFERENCES public.chat_messages(id) ON DELETE SET NULL,
    ADD COLUMN fresh_context boolean NOT NULL DEFAULT true;

CREATE INDEX scheduled_task_runs_chat_idx
    ON public.scheduled_task_runs (chat_id, started_at DESC)
    WHERE chat_id IS NOT NULL;

CREATE INDEX scheduled_task_runs_trigger_msg_idx
    ON public.scheduled_task_runs (trigger_message_id)
    WHERE trigger_message_id IS NOT NULL;

-- Realtime change notifications for SSE clients (idle-safe: notify_entity_change returns
-- early without calling pg_notify when zero rows are affected).
CREATE TRIGGER realtime_change_ins
    AFTER INSERT ON public.scheduled_tasks
    REFERENCING NEW TABLE AS new_rows
    FOR EACH STATEMENT EXECUTE FUNCTION public.notify_entity_change('scheduled.updated', 'id');

CREATE TRIGGER realtime_change_upd
    AFTER UPDATE ON public.scheduled_tasks
    REFERENCING NEW TABLE AS new_rows
    FOR EACH STATEMENT EXECUTE FUNCTION public.notify_entity_change('scheduled.updated', 'id');

CREATE TRIGGER realtime_change_del
    AFTER DELETE ON public.scheduled_tasks
    REFERENCING OLD TABLE AS old_rows
    FOR EACH STATEMENT EXECUTE FUNCTION public.notify_entity_change('scheduled.updated', 'id');

CREATE TRIGGER realtime_change_ins
    AFTER INSERT ON public.scheduled_task_runs
    REFERENCING NEW TABLE AS new_rows
    FOR EACH STATEMENT EXECUTE FUNCTION public.notify_entity_change('scheduled.updated', 'task_id');

CREATE TRIGGER realtime_change_upd
    AFTER UPDATE ON public.scheduled_task_runs
    REFERENCING NEW TABLE AS new_rows
    FOR EACH STATEMENT EXECUTE FUNCTION public.notify_entity_change('scheduled.updated', 'task_id');

CREATE TRIGGER realtime_change_del
    AFTER DELETE ON public.scheduled_task_runs
    REFERENCING OLD TABLE AS old_rows
    FOR EACH STATEMENT EXECUTE FUNCTION public.notify_entity_change('scheduled.updated', 'task_id');

-- +goose Down
DROP TRIGGER IF EXISTS realtime_change_del ON public.scheduled_task_runs;
DROP TRIGGER IF EXISTS realtime_change_upd ON public.scheduled_task_runs;
DROP TRIGGER IF EXISTS realtime_change_ins ON public.scheduled_task_runs;
DROP TRIGGER IF EXISTS realtime_change_del ON public.scheduled_tasks;
DROP TRIGGER IF EXISTS realtime_change_upd ON public.scheduled_tasks;
DROP TRIGGER IF EXISTS realtime_change_ins ON public.scheduled_tasks;

DROP INDEX IF EXISTS public.scheduled_task_runs_trigger_msg_idx;
DROP INDEX IF EXISTS public.scheduled_task_runs_chat_idx;
ALTER TABLE public.scheduled_task_runs
    DROP COLUMN IF EXISTS fresh_context,
    DROP COLUMN IF EXISTS trigger_message_id;

DROP INDEX IF EXISTS public.scheduled_tasks_space_id_idx;
DROP INDEX IF EXISTS public.scheduled_tasks_chat_id_uidx;
ALTER TABLE public.scheduled_tasks
    DROP COLUMN IF EXISTS fresh_context_per_run,
    DROP COLUMN IF EXISTS fresh_chat_per_run,
    DROP COLUMN IF EXISTS chat_id,
    DROP COLUMN IF EXISTS space_id;
