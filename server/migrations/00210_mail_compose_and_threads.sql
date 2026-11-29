-- +goose Up
-- Full Mail Reader & Gated Compose/Reply: SMTP settings on mail_accounts and
-- human-approved outbound mail_drafts table.

ALTER TABLE mail_accounts
  ADD COLUMN IF NOT EXISTS smtp_host text NOT NULL DEFAULT '',
  ADD COLUMN IF NOT EXISTS smtp_port int NOT NULL DEFAULT 587;

CREATE TABLE mail_drafts (
  id             uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  workspace_id   uuid NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  user_id        uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  session_id     uuid,
  persona_id     uuid,
  to_addrs       jsonb NOT NULL DEFAULT '[]'::jsonb,
  cc_addrs       jsonb NOT NULL DEFAULT '[]'::jsonb,
  bcc_addrs      jsonb NOT NULL DEFAULT '[]'::jsonb,
  subject        text NOT NULL DEFAULT '',
  body_text      text NOT NULL DEFAULT '',
  in_reply_to    text NOT NULL DEFAULT '',
  references_hdr text NOT NULL DEFAULT '',
  thread_folder  text NOT NULL DEFAULT '',
  thread_uid     bigint NOT NULL DEFAULT 0,
  status         text NOT NULL DEFAULT 'pending_approval' CHECK (status IN ('pending_approval', 'saved_to_imap', 'sent', 'rejected')),
  reason         text NOT NULL DEFAULT '',
  imap_draft_uid bigint,
  sent_at        timestamptz,
  created_at     timestamptz NOT NULL DEFAULT now(),
  updated_at     timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX mail_drafts_workspace_user_status_created_idx
  ON mail_drafts (workspace_id, user_id, status, created_at DESC);

-- +goose Down
DROP TABLE IF EXISTS mail_drafts;

ALTER TABLE mail_accounts
  DROP COLUMN IF EXISTS smtp_port,
  DROP COLUMN IF EXISTS smtp_host;
