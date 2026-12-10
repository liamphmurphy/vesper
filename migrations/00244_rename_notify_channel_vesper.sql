-- +goose Up
-- Rename the Postgres NOTIFY channel used by realtime/push/runner change
-- triggers from 'lazyagents_changes' to 'vesper_changes'.

-- +goose StatementBegin
CREATE OR REPLACE FUNCTION public.notify_change() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
BEGIN
 PERFORM pg_notify('vesper_changes', json_build_object('type', TG_ARGV[0], 'ids', ARRAY[]::text[])::text);
 RETURN NULL;
END;
$$;
-- +goose StatementEnd

-- +goose StatementBegin
CREATE OR REPLACE FUNCTION public.notify_chat_change() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
DECLARE ids text[];
BEGIN
 IF TG_OP = 'DELETE' THEN
  SELECT coalesce(array_agg(i), ARRAY[]::text[]) INTO ids FROM (SELECT DISTINCT to_jsonb(r)->>TG_ARGV[1] AS i FROM old_rows r LIMIT 50) s;
 ELSE
  SELECT coalesce(array_agg(i), ARRAY[]::text[]) INTO ids FROM (SELECT DISTINCT to_jsonb(r)->>TG_ARGV[1] AS i FROM new_rows r LIMIT 50) s;
 END IF;
 PERFORM pg_notify('vesper_changes', json_build_object('type', TG_ARGV[0], 'ids', ids)::text);
 RETURN NULL;
END;
$$;
-- +goose StatementEnd

-- +goose StatementBegin
CREATE OR REPLACE FUNCTION public.notify_entity_change() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
DECLARE ids text[];
DECLARE cols text[] := TG_ARGV[1:TG_NARGS - 1];
BEGIN
 IF TG_OP = 'DELETE' THEN
  SELECT array_agg(i) INTO ids FROM (SELECT DISTINCT to_jsonb(r)->>c AS i FROM old_rows r CROSS JOIN unnest(cols) c WHERE to_jsonb(r)->>c IS NOT NULL LIMIT 51) s;
 ELSE
  SELECT array_agg(i) INTO ids FROM (SELECT DISTINCT to_jsonb(r)->>c AS i FROM new_rows r CROSS JOIN unnest(cols) c WHERE to_jsonb(r)->>c IS NOT NULL LIMIT 51) s;
 END IF;
 IF ids IS NULL THEN
  RETURN NULL;
 END IF;
 IF cardinality(ids) > 50 THEN
  ids := ARRAY[]::text[];
 END IF;
 PERFORM pg_notify('vesper_changes', json_build_object('type', TG_ARGV[0], 'ids', ids)::text);
 RETURN NULL;
END;
$$;
-- +goose StatementEnd

-- +goose StatementBegin
CREATE OR REPLACE FUNCTION public.notify_ticket_epic_change() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
DECLARE ids text[];
BEGIN
 IF TG_OP = 'INSERT' THEN
  SELECT array_agg(i) INTO ids FROM (SELECT DISTINCT epic_id::text AS i FROM new_rows WHERE epic_id IS NOT NULL LIMIT 51) s;
 ELSIF TG_OP = 'DELETE' THEN
  SELECT array_agg(i) INTO ids FROM (SELECT DISTINCT epic_id::text AS i FROM old_rows WHERE epic_id IS NOT NULL LIMIT 51) s;
 ELSE
  SELECT array_agg(i) INTO ids FROM (
   SELECT DISTINCT e::text AS i
   FROM old_rows o JOIN new_rows n ON n.id = o.id
   CROSS JOIN LATERAL (VALUES (o.epic_id), (n.epic_id)) v(e)
   WHERE e IS NOT NULL
     AND (o.epic_id IS DISTINCT FROM n.epic_id
       OR o.status IS DISTINCT FROM n.status
       OR o.estimate_points IS DISTINCT FROM n.estimate_points)
   LIMIT 51) s;
 END IF;
 IF ids IS NULL THEN
  RETURN NULL;
 END IF;
 IF cardinality(ids) > 50 THEN
  ids := ARRAY[]::text[];
 END IF;
 PERFORM pg_notify('vesper_changes', json_build_object('type', 'epic.updated', 'ids', ids)::text);
 RETURN NULL;
END;
$$;
-- +goose StatementEnd

-- +goose Down
-- +goose StatementBegin
CREATE OR REPLACE FUNCTION public.notify_change() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
BEGIN
 PERFORM pg_notify('lazyagents_changes', json_build_object('type', TG_ARGV[0], 'ids', ARRAY[]::text[])::text);
 RETURN NULL;
END;
$$;
-- +goose StatementEnd

-- +goose StatementBegin
CREATE OR REPLACE FUNCTION public.notify_chat_change() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
DECLARE ids text[];
BEGIN
 IF TG_OP = 'DELETE' THEN
  SELECT coalesce(array_agg(i), ARRAY[]::text[]) INTO ids FROM (SELECT DISTINCT to_jsonb(r)->>TG_ARGV[1] AS i FROM old_rows r LIMIT 50) s;
 ELSE
  SELECT coalesce(array_agg(i), ARRAY[]::text[]) INTO ids FROM (SELECT DISTINCT to_jsonb(r)->>TG_ARGV[1] AS i FROM new_rows r LIMIT 50) s;
 END IF;
 PERFORM pg_notify('lazyagents_changes', json_build_object('type', TG_ARGV[0], 'ids', ids)::text);
 RETURN NULL;
END;
$$;
-- +goose StatementEnd

-- +goose StatementBegin
CREATE OR REPLACE FUNCTION public.notify_entity_change() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
DECLARE ids text[];
DECLARE cols text[] := TG_ARGV[1:TG_NARGS - 1];
BEGIN
 IF TG_OP = 'DELETE' THEN
  SELECT array_agg(i) INTO ids FROM (SELECT DISTINCT to_jsonb(r)->>c AS i FROM old_rows r CROSS JOIN unnest(cols) c WHERE to_jsonb(r)->>c IS NOT NULL LIMIT 51) s;
 ELSE
  SELECT array_agg(i) INTO ids FROM (SELECT DISTINCT to_jsonb(r)->>c AS i FROM new_rows r CROSS JOIN unnest(cols) c WHERE to_jsonb(r)->>c IS NOT NULL LIMIT 51) s;
 END IF;
 IF ids IS NULL THEN
  RETURN NULL;
 END IF;
 IF cardinality(ids) > 50 THEN
  ids := ARRAY[]::text[];
 END IF;
 PERFORM pg_notify('lazyagents_changes', json_build_object('type', TG_ARGV[0], 'ids', ids)::text);
 RETURN NULL;
END;
$$;
-- +goose StatementEnd

-- +goose StatementBegin
CREATE OR REPLACE FUNCTION public.notify_ticket_epic_change() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
DECLARE ids text[];
BEGIN
 IF TG_OP = 'INSERT' THEN
  SELECT array_agg(i) INTO ids FROM (SELECT DISTINCT epic_id::text AS i FROM new_rows WHERE epic_id IS NOT NULL LIMIT 51) s;
 ELSIF TG_OP = 'DELETE' THEN
  SELECT array_agg(i) INTO ids FROM (SELECT DISTINCT epic_id::text AS i FROM old_rows WHERE epic_id IS NOT NULL LIMIT 51) s;
 ELSE
  SELECT array_agg(i) INTO ids FROM (
   SELECT DISTINCT e::text AS i
   FROM old_rows o JOIN new_rows n ON n.id = o.id
   CROSS JOIN LATERAL (VALUES (o.epic_id), (n.epic_id)) v(e)
   WHERE e IS NOT NULL
     AND (o.epic_id IS DISTINCT FROM n.epic_id
       OR o.status IS DISTINCT FROM n.status
       OR o.estimate_points IS DISTINCT FROM n.estimate_points)
   LIMIT 51) s;
 END IF;
 IF ids IS NULL THEN
  RETURN NULL;
 END IF;
 IF cardinality(ids) > 50 THEN
  ids := ARRAY[]::text[];
 END IF;
 PERFORM pg_notify('lazyagents_changes', json_build_object('type', 'epic.updated', 'ids', ids)::text);
 RETURN NULL;
END;
$$;
-- +goose StatementEnd
