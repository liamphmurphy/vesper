-- +goose Up
ALTER TABLE public.agent_tokens
    DROP CONSTRAINT agent_tokens_kind_check,
    ADD CONSTRAINT agent_tokens_kind_check
        CHECK (kind = ANY (ARRAY['run'::text, 'unmanaged'::text, 'policy'::text]));

-- +goose Down
DELETE FROM public.agent_tokens WHERE kind = 'policy';
ALTER TABLE public.agent_tokens
    DROP CONSTRAINT agent_tokens_kind_check,
    ADD CONSTRAINT agent_tokens_kind_check
        CHECK (kind = ANY (ARRAY['run'::text, 'unmanaged'::text]));
