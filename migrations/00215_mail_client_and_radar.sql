-- +goose Up
-- Full Native Mail Client (multi-account, synced folder/message cache, newsletter rollup &
-- RFC 8058 unsubscribe, sender screener) and Waiting-For / Snooze Radar.

ALTER TABLE mail_accounts
  DROP CONSTRAINT IF EXISTS mail_accounts_workspace_id_user_id_key;

ALTER TABLE mail_accounts
  ADD COLUMN IF NOT EXISTS display_name text NOT NULL DEFAULT '' CHECK (length(display_name) <= 120),
  ADD COLUMN IF NOT EXISTS provider text NOT NULL DEFAULT 'icloud' CHECK (provider IN ('icloud', 'fastmail', 'gmail_oauth', 'jmap', 'imap')),
  ADD COLUMN IF NOT EXISTS auth_mode text NOT NULL DEFAULT 'password' CHECK (auth_mode IN ('password', 'oauth2')),
  ADD COLUMN IF NOT EXISTS is_primary boolean NOT NULL DEFAULT true,
  ADD COLUMN IF NOT EXISTS oauth_token_expires_at timestamptz,
  ADD COLUMN IF NOT EXISTS signature_md text NOT NULL DEFAULT '' CHECK (length(signature_md) <= 4000),
  ADD COLUMN IF NOT EXISTS last_inbox_sync_at timestamptz;

ALTER TABLE mail_accounts
  ADD CONSTRAINT mail_accounts_workspace_user_email_key UNIQUE (workspace_id, user_id, email);

ALTER TABLE mail_drafts
  ADD COLUMN IF NOT EXISTS account_id uuid REFERENCES mail_accounts(id) ON DELETE CASCADE;

UPDATE mail_drafts d
SET account_id = (
  SELECT a.id
  FROM mail_accounts a
  WHERE a.workspace_id = d.workspace_id
    AND a.user_id = d.user_id
  ORDER BY a.is_primary DESC, a.created_at ASC
  LIMIT 1
)
WHERE d.account_id IS NULL;

-- Ephemeral synced mailbox metadata per account (excluded from transfer export; refilled on sync).
CREATE TABLE mail_folders (
  id           uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  workspace_id uuid NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  user_id      uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  account_id   uuid NOT NULL REFERENCES mail_accounts(id) ON DELETE CASCADE,
  name         text NOT NULL,
  delimiter    text NOT NULL DEFAULT '/',
  total_count  integer NOT NULL DEFAULT 0,
  unseen_count integer NOT NULL DEFAULT 0,
  uid_validity bigint NOT NULL DEFAULT 0,
  synced_at    timestamptz NOT NULL DEFAULT now(),
  UNIQUE (account_id, name)
);

CREATE INDEX mail_folders_account_idx
  ON mail_folders (account_id, name);

-- Ephemeral synced message cache for fast native inbox browsing, full-text search,
-- newsletter rollup, and reply detection (excluded from transfer export; refilled on sync).
CREATE TABLE mail_messages (
  id                    uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  workspace_id          uuid NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  user_id               uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  account_id            uuid NOT NULL REFERENCES mail_accounts(id) ON DELETE CASCADE,
  folder                text NOT NULL DEFAULT 'INBOX',
  uid_validity          bigint NOT NULL DEFAULT 0,
  imap_uid              bigint NOT NULL,
  message_id            text NOT NULL DEFAULT '',
  in_reply_to           text NOT NULL DEFAULT '',
  thread_key            text NOT NULL DEFAULT '',
  from_email            text NOT NULL DEFAULT '',
  from_name             text NOT NULL DEFAULT '',
  to_addrs              jsonb NOT NULL DEFAULT '[]'::jsonb,
  cc_addrs              jsonb NOT NULL DEFAULT '[]'::jsonb,
  subject               text NOT NULL DEFAULT '',
  snippet               text NOT NULL DEFAULT '',
  date_utc              timestamptz NOT NULL DEFAULT now(),
  seen                  boolean NOT NULL DEFAULT false,
  flagged               boolean NOT NULL DEFAULT false,
  has_attachments       boolean NOT NULL DEFAULT false,
  is_newsletter         boolean NOT NULL DEFAULT false,
  list_unsubscribe_url  text NOT NULL DEFAULT '',
  list_unsubscribe_post text NOT NULL DEFAULT '',
  archived              boolean NOT NULL DEFAULT false,
  snoozed_until         timestamptz,
  raw_size              bigint NOT NULL DEFAULT 0,
  synced_at             timestamptz NOT NULL DEFAULT now(),
  UNIQUE (account_id, folder, imap_uid)
);

CREATE INDEX mail_messages_account_folder_date_idx
  ON mail_messages (account_id, folder, archived, date_utc DESC, imap_uid DESC);

CREATE INDEX mail_messages_ws_user_thread_idx
  ON mail_messages (workspace_id, user_id, thread_key)
  WHERE thread_key <> '';

CREATE INDEX mail_messages_search_idx
  ON mail_messages
  USING GIN (to_tsvector('english', subject || ' ' || from_name || ' ' || from_email || ' ' || snippet));

-- Durable user Waiting-For & Snooze Radar trackers (exported automatically by transfer).
CREATE TABLE mail_followups (
  id                 uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  workspace_id       uuid NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  user_id            uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  account_id         uuid REFERENCES mail_accounts(id) ON DELETE CASCADE,
  kind               text NOT NULL CHECK (kind IN ('waiting_for', 'snooze')),
  folder             text NOT NULL DEFAULT 'INBOX',
  imap_uid           bigint NOT NULL DEFAULT 0,
  message_id         text NOT NULL DEFAULT '',
  thread_key         text NOT NULL DEFAULT '',
  subject            text NOT NULL DEFAULT '',
  counterparty_email text NOT NULL DEFAULT '',
  counterparty_name  text NOT NULL DEFAULT '',
  note               text NOT NULL DEFAULT '',
  due_at             timestamptz NOT NULL,
  status             text NOT NULL DEFAULT 'active' CHECK (status IN ('active', 'due', 'replied', 'dismissed')),
  calendar_event_id  uuid,
  resolved_at        timestamptz,
  created_at         timestamptz NOT NULL DEFAULT now(),
  updated_at         timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX mail_followups_ws_user_status_due_idx
  ON mail_followups (workspace_id, user_id, status, due_at ASC);

-- Durable per-sender screening & newsletter/unsubscribe decisions (exported automatically).
CREATE TABLE mail_sender_decisions (
  id           uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  workspace_id uuid NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  user_id      uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  sender_email text NOT NULL CHECK (length(btrim(sender_email)) BETWEEN 3 AND 320),
  decision     text NOT NULL CHECK (decision IN ('allow', 'newsletter', 'screen_out', 'unsubscribed')),
  note         text NOT NULL DEFAULT '',
  updated_at   timestamptz NOT NULL DEFAULT now(),
  UNIQUE (workspace_id, user_id, sender_email)
);

-- +goose Down
DROP TABLE IF EXISTS mail_sender_decisions;
DROP TABLE IF EXISTS mail_followups;
DROP TABLE IF EXISTS mail_messages;
DROP TABLE IF EXISTS mail_folders;

ALTER TABLE mail_drafts
  DROP COLUMN IF EXISTS account_id;

ALTER TABLE mail_accounts
  DROP CONSTRAINT IF EXISTS mail_accounts_workspace_user_email_key;

ALTER TABLE mail_accounts
  DROP COLUMN IF EXISTS last_inbox_sync_at,
  DROP COLUMN IF EXISTS signature_md,
  DROP COLUMN IF EXISTS oauth_token_expires_at,
  DROP COLUMN IF EXISTS is_primary,
  DROP COLUMN IF EXISTS auth_mode,
  DROP COLUMN IF EXISTS provider,
  DROP COLUMN IF EXISTS display_name;

ALTER TABLE mail_accounts
  ADD CONSTRAINT mail_accounts_workspace_id_user_id_key UNIQUE (workspace_id, user_id);
