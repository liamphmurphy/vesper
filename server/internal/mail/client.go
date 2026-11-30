package mail

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net"
	"net/http"
	"net/netip"
	"net/url"
	"sort"
	"strings"
	"time"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/store"
)

const (
	ProviderICloud     = "icloud"
	ProviderFastmail   = "fastmail"
	ProviderGmailOAuth = "gmail_oauth"
	ProviderJMAP       = "jmap"
	ProviderIMAP       = "imap"

	AuthModePassword = "password"
	AuthModeOAuth2   = "oauth2"

	SenderDecisionAllow        = "allow"
	SenderDecisionNewsletter   = "newsletter"
	SenderDecisionScreenOut    = "screen_out"
	SenderDecisionUnsubscribed = "unsubscribed"
)

// ProviderPreset describes default connection settings for a mail provider.
type ProviderPreset struct {
	ID         string `json:"id"`
	Label      string `json:"label"`
	IMAPHost   string `json:"imap_host"`
	IMAPPort   int    `json:"imap_port"`
	SMTPHost   string `json:"smtp_host"`
	SMTPPort   int    `json:"smtp_port"`
	CardDAVURL string `json:"carddav_url"`
	AuthMode   string `json:"auth_mode"`
	Notes      string `json:"notes,omitempty"`
}

// ProviderPresets returns the built-in mail provider presets.
func ProviderPresets() []ProviderPreset {
	return []ProviderPreset{
		{
			ID:         ProviderICloud,
			Label:      "iCloud Mail",
			IMAPHost:   "imap.mail.me.com",
			IMAPPort:   993,
			SMTPHost:   "smtp.mail.me.com",
			SMTPPort:   587,
			CardDAVURL: "https://contacts.icloud.com/",
			AuthMode:   AuthModePassword,
			Notes:      "Use an Apple App-Specific Password from appleid.apple.com.",
		},
		{
			ID:         ProviderFastmail,
			Label:      "Fastmail",
			IMAPHost:   "imap.fastmail.com",
			IMAPPort:   993,
			SMTPHost:   "smtp.fastmail.com",
			SMTPPort:   465,
			CardDAVURL: "https://carddav.fastmail.com/",
			AuthMode:   AuthModePassword,
			Notes:      "Use a Fastmail App Password with Mail + Contacts access.",
		},
		{
			ID:         ProviderGmailOAuth,
			Label:      "Gmail (OAuth2 / XOAUTH2)",
			IMAPHost:   "imap.gmail.com",
			IMAPPort:   993,
			SMTPHost:   "smtp.gmail.com",
			SMTPPort:   587,
			CardDAVURL: "",
			AuthMode:   AuthModeOAuth2,
			Notes:      "Uses SASL XOAUTH2 with an OAuth2 access token (or switch to password for a Gmail App Password).",
		},
		{
			ID:         ProviderJMAP,
			Label:      "JMAP / Fastmail-compatible",
			IMAPHost:   "imap.fastmail.com",
			IMAPPort:   993,
			SMTPHost:   "smtp.fastmail.com",
			SMTPPort:   465,
			CardDAVURL: "",
			AuthMode:   AuthModePassword,
			Notes:      "Connects via IMAP/SMTP bridge endpoints alongside JMAP-compatible providers.",
		},
		{
			ID:         ProviderIMAP,
			Label:      "Custom IMAP / SMTP",
			IMAPHost:   "",
			IMAPPort:   993,
			SMTPHost:   "",
			SMTPPort:   587,
			CardDAVURL: "",
			AuthMode:   AuthModePassword,
			Notes:      "Specify your provider's IMAP and SMTP hostnames and ports.",
		},
	}
}

func resolveProviderPreset(id string) (ProviderPreset, bool) {
	id = strings.ToLower(strings.TrimSpace(id))
	for _, p := range ProviderPresets() {
		if p.ID == id {
			return p, true
		}
	}
	return ProviderPreset{}, false
}

// AccountSummary is the API-safe representation of a configured mail account.
type AccountSummary struct {
	ID                   uuid.UUID  `json:"id"`
	WorkspaceID          uuid.UUID  `json:"workspace_id"`
	UserID               uuid.UUID  `json:"user_id"`
	DisplayName          string     `json:"display_name"`
	Provider             string     `json:"provider"`
	AuthMode             string     `json:"auth_mode"`
	IsPrimary            bool       `json:"is_primary"`
	Enabled              bool       `json:"enabled"`
	DryRun               bool       `json:"dry_run"`
	Email                string     `json:"email"`
	IMAPHost             string     `json:"imap_host"`
	IMAPPort             int        `json:"imap_port"`
	SMTPHost             string     `json:"smtp_host"`
	SMTPPort             int        `json:"smtp_port"`
	CardDAVURL           string     `json:"carddav_url"`
	DefaultFolder        string     `json:"default_folder"`
	AllowedFolders       []string   `json:"allowed_folders"`
	TriagePolicy         string     `json:"triage_policy"`
	PinnedModel          string     `json:"pinned_model"`
	PollIntervalSeconds  int        `json:"poll_interval_seconds"`
	SignatureMD          string     `json:"signature_md"`
	OAuthTokenExpiresAt  *time.Time `json:"oauth_token_expires_at,omitempty"`
	LastSyncedAt         *time.Time `json:"last_synced_at,omitempty"`
	LastInboxSyncAt      *time.Time `json:"last_inbox_sync_at,omitempty"`
	LastContactsSyncedAt *time.Time `json:"last_contacts_synced_at,omitempty"`
	LastError            string     `json:"last_error"`
	CreatedAt            time.Time  `json:"created_at"`
	UpdatedAt            time.Time  `json:"updated_at"`
}

// CreateAccountInput holds fields for adding a mail account.
type CreateAccountInput struct {
	DisplayName         string     `json:"display_name"`
	Provider            string     `json:"provider"`
	AuthMode            string     `json:"auth_mode"`
	IsPrimary           bool       `json:"is_primary"`
	Enabled             *bool      `json:"enabled,omitempty"`
	DryRun              *bool      `json:"dry_run,omitempty"`
	Email               string     `json:"email"`
	Password            string     `json:"password"`
	IMAPHost            string     `json:"imap_host"`
	IMAPPort            int        `json:"imap_port"`
	SMTPHost            string     `json:"smtp_host"`
	SMTPPort            int        `json:"smtp_port"`
	CardDAVURL          string     `json:"carddav_url"`
	DefaultFolder       string     `json:"default_folder"`
	AllowedFolders      []string   `json:"allowed_folders"`
	TriagePolicy        string     `json:"triage_policy"`
	PinnedModel         string     `json:"pinned_model"`
	PollIntervalSeconds int        `json:"poll_interval_seconds"`
	SignatureMD         string     `json:"signature_md"`
	OAuthTokenExpiresAt *time.Time `json:"oauth_token_expires_at,omitempty"`
}

// UpdateAccountInput holds optional fields for updating an existing mail account.
type UpdateAccountInput struct {
	DisplayName         *string    `json:"display_name,omitempty"`
	Provider            *string    `json:"provider,omitempty"`
	AuthMode            *string    `json:"auth_mode,omitempty"`
	IsPrimary           *bool      `json:"is_primary,omitempty"`
	Enabled             *bool      `json:"enabled,omitempty"`
	DryRun              *bool      `json:"dry_run,omitempty"`
	Email               *string    `json:"email,omitempty"`
	Password            *string    `json:"password,omitempty"`
	IMAPHost            *string    `json:"imap_host,omitempty"`
	IMAPPort            *int       `json:"imap_port,omitempty"`
	SMTPHost            *string    `json:"smtp_host,omitempty"`
	SMTPPort            *int       `json:"smtp_port,omitempty"`
	CardDAVURL          *string    `json:"carddav_url,omitempty"`
	DefaultFolder       *string    `json:"default_folder,omitempty"`
	AllowedFolders      *[]string  `json:"allowed_folders,omitempty"`
	TriagePolicy        *string    `json:"triage_policy,omitempty"`
	PinnedModel         *string    `json:"pinned_model,omitempty"`
	PollIntervalSeconds *int       `json:"poll_interval_seconds,omitempty"`
	SignatureMD         *string    `json:"signature_md,omitempty"`
	OAuthTokenExpiresAt *time.Time `json:"oauth_token_expires_at,omitempty"`
}

func toAccountSummary(row store.MailAccount) AccountSummary {
	allowed := row.AllowedFolders
	if allowed == nil {
		allowed = []string{}
	}
	return AccountSummary{
		ID:                   row.ID,
		WorkspaceID:          row.WorkspaceID,
		UserID:               row.UserID,
		DisplayName:          row.DisplayName,
		Provider:             row.Provider,
		AuthMode:             row.AuthMode,
		IsPrimary:            row.IsPrimary,
		Enabled:              row.Enabled,
		DryRun:               row.DryRun,
		Email:                row.Email,
		IMAPHost:             row.ImapHost,
		IMAPPort:             int(row.ImapPort),
		SMTPHost:             row.SmtpHost,
		SMTPPort:             int(row.SmtpPort),
		CardDAVURL:           row.CarddavUrl,
		DefaultFolder:        row.DefaultFolder,
		AllowedFolders:       allowed,
		TriagePolicy:         row.TriagePolicy,
		PinnedModel:          row.PinnedModel,
		PollIntervalSeconds:  int(row.PollIntervalSeconds),
		SignatureMD:          row.SignatureMd,
		OAuthTokenExpiresAt:  row.OauthTokenExpiresAt,
		LastSyncedAt:         row.LastSyncedAt,
		LastInboxSyncAt:      row.LastInboxSyncAt,
		LastContactsSyncedAt: row.LastContactsSyncedAt,
		LastError:            row.LastError,
		CreatedAt:            row.CreatedAt,
		UpdatedAt:            row.UpdatedAt,
	}
}

func (s *Service) accountCredentials(acct store.MailAccount) (AccountCredentials, error) {
	creds, err := s.credentialsFor(acct)
	if err != nil {
		return AccountCredentials{}, err
	}
	creds.AuthMode = acct.AuthMode
	creds.SMTPHost = acct.SmtpHost
	creds.SMTPPort = int(acct.SmtpPort)
	return creds, nil
}

func (s *Service) getAccountOwnedByID(ctx context.Context, ws, user, accountID uuid.UUID) (store.MailAccount, error) {
	acct, err := s.queries().GetMailAccountByID(ctx, accountID)
	if errors.Is(err, pgx.ErrNoRows) {
		return store.MailAccount{}, fmt.Errorf("mail account: %w", apperr.ErrNotFound)
	}
	if err != nil {
		return store.MailAccount{}, err
	}
	if acct.WorkspaceID != ws || acct.UserID != user {
		return store.MailAccount{}, fmt.Errorf("mail account: %w", apperr.ErrNotFound)
	}
	return acct, nil
}

// ListAccounts returns all configured mail accounts for the user in priority order.
func (s *Service) ListAccounts(ctx context.Context, ws, user uuid.UUID) ([]AccountSummary, error) {
	rows, err := s.queries().ListMailAccounts(ctx, store.ListMailAccountsParams{
		WorkspaceID: ws,
		UserID:      user,
	})
	if err != nil {
		return nil, err
	}
	out := make([]AccountSummary, len(rows))
	for i, r := range rows {
		out[i] = toAccountSummary(r)
	}
	return out, nil
}

// CreateAccount adds a new mail account (supporting multiple accounts per user).
func (s *Service) CreateAccount(ctx context.Context, ws, user uuid.UUID, in CreateAccountInput) (AccountSummary, error) {
	if s.Box == nil {
		return AccountSummary{}, apperr.Conflict("SECRETS_KEY is not configured; cannot encrypt mail credentials")
	}
	email := NormalizeEmail(in.Email)
	if email == "" || !strings.Contains(email, "@") {
		return AccountSummary{}, apperr.Invalid("email", "a valid email address is required")
	}
	pw := strings.TrimSpace(in.Password)
	if pw == "" {
		return AccountSummary{}, apperr.Invalid("password", "password or OAuth2 access token is required")
	}

	provider := strings.ToLower(strings.TrimSpace(in.Provider))
	if provider == "" {
		provider = ProviderICloud
	}
	preset, ok := resolveProviderPreset(provider)
	if !ok {
		return AccountSummary{}, apperr.Invalid("provider", "must be one of icloud, fastmail, gmail_oauth, jmap, imap")
	}

	authMode := strings.ToLower(strings.TrimSpace(in.AuthMode))
	if authMode == "" {
		authMode = preset.AuthMode
	}
	if authMode != AuthModePassword && authMode != AuthModeOAuth2 {
		return AccountSummary{}, apperr.Invalid("auth_mode", "must be 'password' or 'oauth2'")
	}

	imapHost := strings.TrimSpace(in.IMAPHost)
	if imapHost == "" {
		imapHost = preset.IMAPHost
	}
	if imapHost == "" {
		imapHost = DefaultIMAPHost
	}
	imapPort := in.IMAPPort
	if imapPort <= 0 {
		imapPort = preset.IMAPPort
	}
	if imapPort < 1 || imapPort > 65535 {
		return AccountSummary{}, apperr.Invalid("imap_port", "must be between 1 and 65535")
	}

	smtpHost := strings.TrimSpace(in.SMTPHost)
	if smtpHost == "" {
		if preset.SMTPHost != "" {
			smtpHost = preset.SMTPHost
		} else {
			smtpHost, _ = DefaultSMTPForIMAP(imapHost)
		}
	}
	smtpPort := in.SMTPPort
	if smtpPort <= 0 {
		if preset.SMTPPort > 0 {
			smtpPort = preset.SMTPPort
		} else {
			_, smtpPort = DefaultSMTPForIMAP(imapHost)
		}
	}
	if smtpPort < 1 || smtpPort > 65535 {
		return AccountSummary{}, apperr.Invalid("smtp_port", "must be between 1 and 65535")
	}

	carddavURL := strings.TrimSpace(in.CardDAVURL)
	if carddavURL == "" {
		carddavURL = preset.CardDAVURL
	}
	displayName := strings.TrimSpace(in.DisplayName)
	if len(displayName) > 120 {
		return AccountSummary{}, apperr.Invalid("display_name", "must be at most 120 characters")
	}
	signatureMD := strings.TrimSpace(in.SignatureMD)
	if len(signatureMD) > 4000 {
		return AccountSummary{}, apperr.Invalid("signature_md", "must be at most 4000 characters")
	}

	defaultFolder := strings.TrimSpace(in.DefaultFolder)
	if defaultFolder == "" {
		defaultFolder = DefaultFolder
	}
	allowed := CleanFolders(in.AllowedFolders, defaultFolder)
	pollSec := in.PollIntervalSeconds
	if pollSec <= 0 {
		pollSec = DefaultPollInterval
	}
	if pollSec < 15 || pollSec > 3600 {
		return AccountSummary{}, apperr.Invalid("poll_interval_seconds", "must be between 15 and 3600")
	}

	enabled := true
	if in.Enabled != nil {
		enabled = *in.Enabled
	}
	dryRun := true
	if in.DryRun != nil {
		dryRun = *in.DryRun
	}

	nonce, ct, err := s.Box.Seal(ws, secretScope(user), []byte(pw))
	if err != nil {
		return AccountSummary{}, fmt.Errorf("seal mail credentials: %w", err)
	}

	tx, err := s.Pool.Begin(ctx)
	if err != nil {
		return AccountSummary{}, err
	}
	defer tx.Rollback(ctx)

	var existingCount int
	if err := tx.QueryRow(ctx,
		`SELECT count(*)::int FROM mail_accounts WHERE workspace_id = $1 AND user_id = $2`,
		ws, user,
	).Scan(&existingCount); err != nil {
		return AccountSummary{}, err
	}

	isPrimary := in.IsPrimary || existingCount == 0
	if isPrimary && existingCount > 0 {
		if _, err := tx.Exec(ctx,
			`UPDATE mail_accounts SET is_primary = false, updated_at = now()
			 WHERE workspace_id = $1 AND user_id = $2 AND is_primary = true`,
			ws, user,
		); err != nil {
			return AccountSummary{}, err
		}
	}

	var id uuid.UUID
	err = tx.QueryRow(ctx,
		`INSERT INTO mail_accounts (
			workspace_id, user_id, enabled, dry_run, email, imap_host, imap_port,
			smtp_host, smtp_port, carddav_url, password_nonce, password_ciphertext,
			default_folder, allowed_folders, triage_policy, pinned_model,
			poll_interval_seconds, display_name, provider, auth_mode, is_primary,
			oauth_token_expires_at, signature_md
		) VALUES (
			$1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18,$19,$20,$21,$22,$23
		) RETURNING id`,
		ws, user, enabled, dryRun, email, imapHost, int32(imapPort),
		smtpHost, int32(smtpPort), carddavURL, nonce, ct,
		defaultFolder, allowed, strings.TrimSpace(in.TriagePolicy), strings.TrimSpace(in.PinnedModel),
		int32(pollSec), displayName, provider, authMode, isPrimary,
		in.OAuthTokenExpiresAt, signatureMD,
	).Scan(&id)
	if err != nil {
		if strings.Contains(err.Error(), "mail_accounts_workspace_user_email_key") {
			return AccountSummary{}, apperr.Conflict("an account for %s already exists", email)
		}
		return AccountSummary{}, err
	}
	if err := tx.Commit(ctx); err != nil {
		return AccountSummary{}, err
	}

	acct, err := s.getAccountOwnedByID(ctx, ws, user, id)
	if err != nil {
		return AccountSummary{}, err
	}
	return toAccountSummary(acct), nil
}

// UpdateAccount applies partial updates to a single mail account owned by the user.
func (s *Service) UpdateAccount(ctx context.Context, ws, user, accountID uuid.UUID, in UpdateAccountInput) (AccountSummary, error) {
	acct, err := s.getAccountOwnedByID(ctx, ws, user, accountID)
	if err != nil {
		return AccountSummary{}, err
	}

	displayName := acct.DisplayName
	if in.DisplayName != nil {
		displayName = strings.TrimSpace(*in.DisplayName)
		if len(displayName) > 120 {
			return AccountSummary{}, apperr.Invalid("display_name", "must be at most 120 characters")
		}
	}
	provider := acct.Provider
	if in.Provider != nil {
		p := strings.ToLower(strings.TrimSpace(*in.Provider))
		if _, ok := resolveProviderPreset(p); !ok {
			return AccountSummary{}, apperr.Invalid("provider", "must be one of icloud, fastmail, gmail_oauth, jmap, imap")
		}
		provider = p
	}
	authMode := acct.AuthMode
	if in.AuthMode != nil {
		am := strings.ToLower(strings.TrimSpace(*in.AuthMode))
		if am != AuthModePassword && am != AuthModeOAuth2 {
			return AccountSummary{}, apperr.Invalid("auth_mode", "must be 'password' or 'oauth2'")
		}
		authMode = am
	}
	enabled := acct.Enabled
	if in.Enabled != nil {
		enabled = *in.Enabled
	}
	dryRun := acct.DryRun
	if in.DryRun != nil {
		dryRun = *in.DryRun
	}
	email := acct.Email
	if in.Email != nil {
		email = NormalizeEmail(*in.Email)
		if email == "" || !strings.Contains(email, "@") {
			return AccountSummary{}, apperr.Invalid("email", "a valid email address is required")
		}
	}
	imapHost := acct.ImapHost
	if in.IMAPHost != nil && strings.TrimSpace(*in.IMAPHost) != "" {
		imapHost = strings.TrimSpace(*in.IMAPHost)
	}
	imapPort := int(acct.ImapPort)
	if in.IMAPPort != nil {
		if *in.IMAPPort < 1 || *in.IMAPPort > 65535 {
			return AccountSummary{}, apperr.Invalid("imap_port", "must be between 1 and 65535")
		}
		imapPort = *in.IMAPPort
	}
	smtpHost := acct.SmtpHost
	if in.SMTPHost != nil {
		smtpHost = strings.TrimSpace(*in.SMTPHost)
	}
	smtpPort := int(acct.SmtpPort)
	if in.SMTPPort != nil {
		if *in.SMTPPort < 0 || *in.SMTPPort > 65535 {
			return AccountSummary{}, apperr.Invalid("smtp_port", "must be between 0 and 65535")
		}
		smtpPort = *in.SMTPPort
	}
	carddavURL := acct.CarddavUrl
	if in.CardDAVURL != nil {
		carddavURL = strings.TrimSpace(*in.CardDAVURL)
	}
	defaultFolder := acct.DefaultFolder
	if in.DefaultFolder != nil && strings.TrimSpace(*in.DefaultFolder) != "" {
		defaultFolder = strings.TrimSpace(*in.DefaultFolder)
	}
	allowed := acct.AllowedFolders
	if in.AllowedFolders != nil {
		allowed = CleanFolders(*in.AllowedFolders, defaultFolder)
	}
	triagePolicy := acct.TriagePolicy
	if in.TriagePolicy != nil {
		triagePolicy = strings.TrimSpace(*in.TriagePolicy)
	}
	pinnedModel := acct.PinnedModel
	if in.PinnedModel != nil {
		pinnedModel = strings.TrimSpace(*in.PinnedModel)
	}
	pollSec := int(acct.PollIntervalSeconds)
	if in.PollIntervalSeconds != nil {
		if *in.PollIntervalSeconds < 15 || *in.PollIntervalSeconds > 3600 {
			return AccountSummary{}, apperr.Invalid("poll_interval_seconds", "must be between 15 and 3600")
		}
		pollSec = *in.PollIntervalSeconds
	}
	signatureMD := acct.SignatureMd
	if in.SignatureMD != nil {
		signatureMD = strings.TrimSpace(*in.SignatureMD)
		if len(signatureMD) > 4000 {
			return AccountSummary{}, apperr.Invalid("signature_md", "must be at most 4000 characters")
		}
	}
	oauthExp := acct.OauthTokenExpiresAt
	if in.OAuthTokenExpiresAt != nil {
		oauthExp = in.OAuthTokenExpiresAt
	}

	nonce, ct := acct.PasswordNonce, acct.PasswordCiphertext
	if in.Password != nil && strings.TrimSpace(*in.Password) != "" {
		if s.Box == nil {
			return AccountSummary{}, apperr.Conflict("SECRETS_KEY is not configured; cannot encrypt mail credentials")
		}
		var sealErr error
		nonce, ct, sealErr = s.Box.Seal(ws, secretScope(user), []byte(strings.TrimSpace(*in.Password)))
		if sealErr != nil {
			return AccountSummary{}, fmt.Errorf("seal mail credentials: %w", sealErr)
		}
	}

	isPrimary := acct.IsPrimary
	if in.IsPrimary != nil {
		isPrimary = *in.IsPrimary
	}

	tx, err := s.Pool.Begin(ctx)
	if err != nil {
		return AccountSummary{}, err
	}
	defer tx.Rollback(ctx)

	if isPrimary && !acct.IsPrimary {
		if _, err := tx.Exec(ctx,
			`UPDATE mail_accounts SET is_primary = false, updated_at = now()
			 WHERE workspace_id = $1 AND user_id = $2 AND id <> $3`,
			ws, user, accountID,
		); err != nil {
			return AccountSummary{}, err
		}
	}

	_, err = tx.Exec(ctx,
		`UPDATE mail_accounts SET
			display_name = $1, provider = $2, auth_mode = $3, is_primary = $4,
			enabled = $5, dry_run = $6, email = $7, imap_host = $8, imap_port = $9,
			smtp_host = $10, smtp_port = $11, carddav_url = $12,
			password_nonce = $13, password_ciphertext = $14,
			default_folder = $15, allowed_folders = $16, triage_policy = $17,
			pinned_model = $18, poll_interval_seconds = $19, signature_md = $20,
			oauth_token_expires_at = $21, updated_at = now()
		 WHERE id = $22 AND workspace_id = $23 AND user_id = $24`,
		displayName, provider, authMode, isPrimary,
		enabled, dryRun, email, imapHost, int32(imapPort),
		smtpHost, int32(smtpPort), carddavURL,
		nonce, ct,
		defaultFolder, allowed, triagePolicy,
		pinnedModel, int32(pollSec), signatureMD,
		oauthExp, accountID, ws, user,
	)
	if err != nil {
		if strings.Contains(err.Error(), "mail_accounts_workspace_user_email_key") {
			return AccountSummary{}, apperr.Conflict("an account for %s already exists", email)
		}
		return AccountSummary{}, err
	}
	if err := tx.Commit(ctx); err != nil {
		return AccountSummary{}, err
	}

	updated, err := s.getAccountOwnedByID(ctx, ws, user, accountID)
	if err != nil {
		return AccountSummary{}, err
	}
	return toAccountSummary(updated), nil
}

// DeleteAccountByID removes one mail account owned by the user and promotes
// another account to primary if needed.
func (s *Service) DeleteAccountByID(ctx context.Context, ws, user, accountID uuid.UUID) error {
	tx, err := s.Pool.Begin(ctx)
	if err != nil {
		return err
	}
	defer tx.Rollback(ctx)

	var wasPrimary bool
	err = tx.QueryRow(ctx,
		`DELETE FROM mail_accounts
		 WHERE id = $1 AND workspace_id = $2 AND user_id = $3
		 RETURNING is_primary`,
		accountID, ws, user,
	).Scan(&wasPrimary)
	if errors.Is(err, pgx.ErrNoRows) {
		return fmt.Errorf("mail account: %w", apperr.ErrNotFound)
	}
	if err != nil {
		return err
	}
	if wasPrimary {
		_, err = tx.Exec(ctx,
			`UPDATE mail_accounts SET is_primary = true, updated_at = now()
			 WHERE id = (
				SELECT id FROM mail_accounts
				WHERE workspace_id = $1 AND user_id = $2
				ORDER BY created_at ASC, id ASC
				LIMIT 1
			 )`,
			ws, user,
		)
		if err != nil {
			return err
		}
	}
	return tx.Commit(ctx)
}

// SetPrimaryAccount marks the specified account as the user's primary account.
func (s *Service) SetPrimaryAccount(ctx context.Context, ws, user, accountID uuid.UUID) (AccountSummary, error) {
	if _, err := s.getAccountOwnedByID(ctx, ws, user, accountID); err != nil {
		return AccountSummary{}, err
	}
	tx, err := s.Pool.Begin(ctx)
	if err != nil {
		return AccountSummary{}, err
	}
	defer tx.Rollback(ctx)

	if _, err := tx.Exec(ctx,
		`UPDATE mail_accounts SET is_primary = (id = $1), updated_at = now()
		 WHERE workspace_id = $2 AND user_id = $3`,
		accountID, ws, user,
	); err != nil {
		return AccountSummary{}, err
	}
	if err := tx.Commit(ctx); err != nil {
		return AccountSummary{}, err
	}
	updated, err := s.getAccountOwnedByID(ctx, ws, user, accountID)
	if err != nil {
		return AccountSummary{}, err
	}
	return toAccountSummary(updated), nil
}

// --- Local folder & message cache sync ---

// SyncAccountResult summarizes one local inbox/folder sync pass.
type SyncAccountResult struct {
	AccountID       uuid.UUID `json:"account_id"`
	FoldersSynced   int       `json:"folders_synced"`
	MessagesSynced  int       `json:"messages_synced"`
	RepliesResolved int       `json:"replies_resolved"`
	SyncedAt        time.Time `json:"synced_at"`
}

// FolderSummary represents one synced (or default) mailbox folder.
type FolderSummary struct {
	ID          uuid.UUID  `json:"id,omitempty"`
	AccountID   *uuid.UUID `json:"account_id,omitempty"`
	Name        string     `json:"name"`
	Delimiter   string     `json:"delimiter"`
	TotalCount  int        `json:"total_count"`
	UnseenCount int        `json:"unseen_count"`
	UIDValidity uint32     `json:"uid_validity"`
	SyncedAt    *time.Time `json:"synced_at,omitempty"`
}

// CachedMessageInput carries message metadata to upsert into mail_messages.
type CachedMessageInput struct {
	UID                 uint32    `json:"uid"`
	UIDValidity         uint32    `json:"uid_validity"`
	MessageID           string    `json:"message_id"`
	InReplyTo           string    `json:"in_reply_to"`
	ThreadKey           string    `json:"thread_key"`
	FromEmail           string    `json:"from_email"`
	FromName            string    `json:"from_name"`
	ToAddrs             []string  `json:"to_addrs"`
	CcAddrs             []string  `json:"cc_addrs"`
	Subject             string    `json:"subject"`
	Snippet             string    `json:"snippet"`
	DateUTC             time.Time `json:"date_utc"`
	Seen                bool      `json:"seen"`
	Flagged             bool      `json:"flagged"`
	HasAttachments      bool      `json:"has_attachments"`
	IsNewsletter        bool      `json:"is_newsletter"`
	ListID              string    `json:"list_id"`
	ListUnsubscribeURL  string    `json:"list_unsubscribe_url"`
	ListUnsubscribePost string    `json:"list_unsubscribe_post"`
	RawSize             int64     `json:"raw_size"`
}

// ListMessagesFilter configures local inbox browsing and search.
type ListMessagesFilter struct {
	AccountID       *uuid.UUID
	Folder          string
	Query           string
	UnreadOnly      bool
	FlaggedOnly     bool
	NewslettersOnly bool
	IncludeArchived bool
	ScreenerOnly    bool
	Limit           int
	Offset          int
}

// MessageItem is a cached message enriched with sender decision and active follow-up.
type MessageItem struct {
	ID                  uuid.UUID  `json:"id"`
	AccountID           uuid.UUID  `json:"account_id"`
	AccountEmail        string     `json:"account_email"`
	Folder              string     `json:"folder"`
	UIDValidity         uint32     `json:"uid_validity"`
	IMAPUID             uint32     `json:"imap_uid"`
	MessageID           string     `json:"message_id"`
	InReplyTo           string     `json:"in_reply_to"`
	ThreadKey           string     `json:"thread_key"`
	FromEmail           string     `json:"from_email"`
	FromName            string     `json:"from_name"`
	ToAddrs             []string   `json:"to_addrs"`
	CcAddrs             []string   `json:"cc_addrs"`
	Subject             string     `json:"subject"`
	Snippet             string     `json:"snippet"`
	DateUTC             time.Time  `json:"date_utc"`
	Seen                bool       `json:"seen"`
	Flagged             bool       `json:"flagged"`
	HasAttachments      bool       `json:"has_attachments"`
	IsNewsletter        bool       `json:"is_newsletter"`
	ListUnsubscribeURL  string     `json:"list_unsubscribe_url"`
	ListUnsubscribePost string     `json:"list_unsubscribe_post"`
	Archived            bool       `json:"archived"`
	SnoozedUntil        *time.Time `json:"snoozed_until,omitempty"`
	RawSize             int64      `json:"raw_size"`
	SyncedAt            time.Time  `json:"synced_at"`
	SenderDecision      string     `json:"sender_decision,omitempty"`
	ActiveFollowup      *Followup  `json:"active_followup,omitempty"`
}

// MessageStatePatch updates local (and best-effort remote IMAP) message state.
type MessageStatePatch struct {
	Seen         *bool   `json:"seen,omitempty"`
	Flagged      *bool   `json:"flagged,omitempty"`
	Archived     *bool   `json:"archived,omitempty"`
	MoveToFolder *string `json:"move_to_folder,omitempty"`
}

// SyncAccount pulls IMAP folders and recent messages into the local Postgres
// cache, runs reply detection for Waiting-For trackers, and updates last_inbox_sync_at.
func (s *Service) SyncAccount(ctx context.Context, ws, user, accountID uuid.UUID) (SyncAccountResult, error) {
	acct, err := s.getAccountOwnedByID(ctx, ws, user, accountID)
	if err != nil {
		return SyncAccountResult{}, err
	}
	creds, err := s.accountCredentials(acct)
	if err != nil {
		return SyncAccountResult{}, err
	}
	ic, err := s.dialIMAP(ctx, creds)
	if err != nil {
		_ = s.queries().UpdateMailAccountError(ctx, store.UpdateMailAccountErrorParams{
			ID:        acct.ID,
			LastError: err.Error(),
		})
		return SyncAccountResult{}, err
	}
	defer ic.Close()

	mailboxes, err := ic.ListMailboxes(ctx)
	if err != nil {
		return SyncAccountResult{}, err
	}
	for _, mb := range mailboxes {
		delim := mb.Delimiter
		if delim == "" {
			delim = "/"
		}
		if _, err := s.Pool.Exec(ctx,
			`INSERT INTO mail_folders (workspace_id, user_id, account_id, name, delimiter, total_count, unseen_count, synced_at)
			 VALUES ($1,$2,$3,$4,$5,$6,$7,now())
			 ON CONFLICT (account_id, name) DO UPDATE SET
				delimiter = EXCLUDED.delimiter,
				total_count = EXCLUDED.total_count,
				unseen_count = EXCLUDED.unseen_count,
				synced_at = now()`,
			ws, user, acct.ID, mb.Name, delim, int32(mb.Messages), int32(mb.Unseen),
		); err != nil {
			return SyncAccountResult{}, err
		}
	}

	// Choose folders to sync messages from: always INBOX plus Sent/Drafts if listed.
	foldersToSync := []string{"INBOX"}
	hasFolder := map[string]bool{"inbox": true}
	for _, mb := range mailboxes {
		lower := strings.ToLower(strings.TrimSpace(mb.Name))
		if hasFolder[lower] {
			continue
		}
		if lower == "sent" || lower == "sent messages" || lower == "drafts" || lower == "archive" || lower == "newsletters" {
			foldersToSync = append(foldersToSync, mb.Name)
			hasFolder[lower] = true
		}
	}

	sc, hasSyncClient := ic.(SyncClient)
	totalMsgs := 0
	totalReplies := 0
	for _, folder := range foldersToSync {
		var summaries []MessageSummary
		if hasSyncClient {
			summaries, err = sc.FetchFolderMessages(ctx, folder, 50)
		} else {
			summaries, err = ic.Search(ctx, SearchQuery{Mailbox: folder, Limit: 50})
		}
		if err != nil {
			// Non-INBOX folders may not exist on all providers; only fail on INBOX.
			if strings.EqualFold(folder, "INBOX") {
				return SyncAccountResult{}, err
			}
			continue
		}
		cached := make([]CachedMessageInput, 0, len(summaries))
		var uidVal uint32
		for _, m := range summaries {
			if m.UIDValidity > 0 {
				uidVal = m.UIDValidity
			}
			cached = append(cached, CachedMessageInput{
				UID:                 m.UID,
				UIDValidity:         m.UIDValidity,
				MessageID:           m.MessageID,
				InReplyTo:           m.InReplyTo,
				FromEmail:           m.FromEmail,
				FromName:            m.FromName,
				ToAddrs:             m.ToAddrs,
				CcAddrs:             m.CcAddrs,
				Subject:             m.Subject,
				Snippet:             m.Snippet,
				DateUTC:             m.ReceivedAt,
				Seen:                m.Seen,
				Flagged:             m.Flagged,
				HasAttachments:      m.HasAttachments,
				IsNewsletter:        m.ListUnsubscribe || m.ListID != "" || m.ListUnsubscribeURL != "",
				ListID:              m.ListID,
				ListUnsubscribeURL:  m.ListUnsubscribeURL,
				ListUnsubscribePost: m.ListUnsubscribePost,
				RawSize:             m.RawSize,
			})
		}
		n, err := s.UpsertCachedMessages(ctx, ws, user, acct.ID, folder, cached)
		if err != nil {
			return SyncAccountResult{}, err
		}
		totalMsgs += n
		if uidVal > 0 {
			_, _ = s.Pool.Exec(ctx,
				`UPDATE mail_folders SET uid_validity = $1, synced_at = now() WHERE account_id = $2 AND name = $3`,
				int64(uidVal), acct.ID, folder,
			)
		}
		resolved, err := s.DetectRepliesForMessages(ctx, ws, user, acct.ID, summaries)
		if err != nil {
			return SyncAccountResult{}, err
		}
		totalReplies += resolved
	}

	now := time.Now().UTC()
	if _, err := s.Pool.Exec(ctx,
		`UPDATE mail_accounts SET last_inbox_sync_at = $1, last_error = '', updated_at = now() WHERE id = $2`,
		now, acct.ID,
	); err != nil {
		return SyncAccountResult{}, err
	}

	return SyncAccountResult{
		AccountID:       acct.ID,
		FoldersSynced:   len(mailboxes),
		MessagesSynced:  totalMsgs,
		RepliesResolved: totalReplies,
		SyncedAt:        now,
	}, nil
}

// UpsertCachedMessages inserts or refreshes message summaries in mail_messages.
func (s *Service) UpsertCachedMessages(ctx context.Context, ws, user, accountID uuid.UUID, folder string, msgs []CachedMessageInput) (int, error) {
	if len(msgs) == 0 {
		return 0, nil
	}
	folder = strings.TrimSpace(folder)
	if folder == "" {
		folder = "INBOX"
	}
	count := 0
	for _, m := range msgs {
		if m.UID == 0 {
			continue
		}
		fromEmail := NormalizeEmail(m.FromEmail)
		fromName := strings.TrimSpace(m.FromName)
		subject := strings.TrimSpace(m.Subject)
		snippet := SanitizeSnippet(m.Snippet, MaxSnippetRunes)
		msgID := strings.TrimSpace(m.MessageID)
		inReplyTo := strings.TrimSpace(m.InReplyTo)
		threadKey := strings.TrimSpace(m.ThreadKey)
		if threadKey == "" {
			threadKey = ComputeThreadKey(subject, msgID, inReplyTo)
		}
		dateUTC := m.DateUTC
		if dateUTC.IsZero() {
			dateUTC = time.Now().UTC()
		}
		toAddrs := m.ToAddrs
		if toAddrs == nil {
			toAddrs = []string{}
		}
		ccAddrs := m.CcAddrs
		if ccAddrs == nil {
			ccAddrs = []string{}
		}
		toJSON, _ := json.Marshal(toAddrs)
		ccJSON, _ := json.Marshal(ccAddrs)

		isNewsletter := m.IsNewsletter || m.ListUnsubscribeURL != "" || m.ListUnsubscribePost != "" || strings.TrimSpace(m.ListID) != ""

		_, err := s.Pool.Exec(ctx,
			`INSERT INTO mail_messages (
				workspace_id, user_id, account_id, folder, uid_validity, imap_uid,
				message_id, in_reply_to, thread_key, from_email, from_name,
				to_addrs, cc_addrs, subject, snippet, date_utc,
				seen, flagged, has_attachments, is_newsletter,
				list_unsubscribe_url, list_unsubscribe_post, raw_size, synced_at
			) VALUES (
				$1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18,$19,$20,$21,$22,$23,now()
			)
			ON CONFLICT (account_id, folder, imap_uid) DO UPDATE SET
				uid_validity          = EXCLUDED.uid_validity,
				message_id            = CASE WHEN EXCLUDED.message_id <> '' THEN EXCLUDED.message_id ELSE mail_messages.message_id END,
				in_reply_to           = CASE WHEN EXCLUDED.in_reply_to <> '' THEN EXCLUDED.in_reply_to ELSE mail_messages.in_reply_to END,
				thread_key            = CASE WHEN EXCLUDED.thread_key <> '' THEN EXCLUDED.thread_key ELSE mail_messages.thread_key END,
				from_email            = EXCLUDED.from_email,
				from_name             = EXCLUDED.from_name,
				to_addrs              = EXCLUDED.to_addrs,
				cc_addrs              = EXCLUDED.cc_addrs,
				subject               = EXCLUDED.subject,
				snippet               = CASE WHEN EXCLUDED.snippet <> '' THEN EXCLUDED.snippet ELSE mail_messages.snippet END,
				date_utc              = EXCLUDED.date_utc,
				seen                  = EXCLUDED.seen,
				flagged               = EXCLUDED.flagged,
				has_attachments       = EXCLUDED.has_attachments,
				is_newsletter         = EXCLUDED.is_newsletter,
				list_unsubscribe_url  = EXCLUDED.list_unsubscribe_url,
				list_unsubscribe_post = EXCLUDED.list_unsubscribe_post,
				raw_size              = EXCLUDED.raw_size,
				synced_at             = now()`,
			ws, user, accountID, folder, int64(m.UIDValidity), int64(m.UID),
			msgID, inReplyTo, threadKey, fromEmail, fromName,
			toJSON, ccJSON, subject, snippet, dateUTC.UTC(),
			m.Seen, m.Flagged, m.HasAttachments, isNewsletter,
			strings.TrimSpace(m.ListUnsubscribeURL), strings.TrimSpace(m.ListUnsubscribePost), m.RawSize,
		)
		if err != nil {
			return count, err
		}
		count++
	}
	return count, nil
}

// ListFolders returns synced mailbox folders for the user (optionally scoped to
// one account), falling back to sensible defaults when no sync has run yet.
func (s *Service) ListFolders(ctx context.Context, ws, user uuid.UUID, accountID *uuid.UUID) ([]FolderSummary, error) {
	args := []any{ws, user}
	where := "workspace_id = $1 AND user_id = $2"
	if accountID != nil {
		args = append(args, *accountID)
		where += fmt.Sprintf(" AND account_id = $%d", len(args))
	}
	rows, err := s.Pool.Query(ctx,
		`SELECT id, account_id, name, delimiter, total_count, unseen_count, uid_validity, synced_at
		 FROM mail_folders
		 WHERE `+where+`
		 ORDER BY (lower(name) = 'inbox') DESC, name ASC`,
		args...,
	)
	if err != nil {
		return nil, err
	}
	defer rows.Close()

	var out []FolderSummary
	for rows.Next() {
		var f FolderSummary
		var acctID uuid.UUID
		var uidVal int64
		var syncedAt time.Time
		if err := rows.Scan(&f.ID, &acctID, &f.Name, &f.Delimiter, &f.TotalCount, &f.UnseenCount, &uidVal, &syncedAt); err != nil {
			return nil, err
		}
		f.AccountID = &acctID
		if uidVal > 0 {
			f.UIDValidity = uint32(uidVal)
		}
		f.SyncedAt = &syncedAt
		out = append(out, f)
	}
	if err := rows.Err(); err != nil {
		return nil, err
	}
	if len(out) == 0 {
		return []FolderSummary{
			{Name: "INBOX", Delimiter: "/"},
			{Name: "Sent", Delimiter: "/"},
			{Name: "Drafts", Delimiter: "/"},
			{Name: "Archive", Delimiter: "/"},
			{Name: "Newsletters", Delimiter: "/"},
			{Name: "Low Priority", Delimiter: "/"},
		}, nil
	}
	return out, nil
}

// ListMessages queries the local synced message cache with full-text/ILIKE
// search, unread/flagged/newsletter/screener filters, sender decisions, and
// active follow-ups.
func (s *Service) ListMessages(ctx context.Context, ws, user uuid.UUID, f ListMessagesFilter) ([]MessageItem, error) {
	limit := f.Limit
	if limit <= 0 {
		limit = 50
	}
	if limit > 200 {
		limit = 200
	}
	offset := f.Offset
	if offset < 0 {
		offset = 0
	}

	args := []any{ws, user}
	where := []string{"m.workspace_id = $1", "m.user_id = $2"}

	if f.AccountID != nil {
		args = append(args, *f.AccountID)
		where = append(where, fmt.Sprintf("m.account_id = $%d", len(args)))
	}
	if folder := strings.TrimSpace(f.Folder); folder != "" {
		args = append(args, folder)
		where = append(where, fmt.Sprintf("lower(m.folder) = lower($%d)", len(args)))
	}
	if f.UnreadOnly {
		where = append(where, "NOT m.seen")
	}
	if f.FlaggedOnly {
		where = append(where, "m.flagged")
	}
	if f.NewslettersOnly {
		where = append(where, "(m.is_newsletter OR sd.decision = 'newsletter')")
	}
	if !f.IncludeArchived {
		where = append(where, "NOT m.archived AND (m.snoozed_until IS NULL OR m.snoozed_until <= now())")
	}
	if f.ScreenerOnly {
		where = append(where, `sd.decision IS NULL AND NOT EXISTS (
			SELECT 1 FROM mail_contacts c
			WHERE c.account_id = m.account_id AND c.email = lower(m.from_email)
		)`)
	}
	if q := strings.TrimSpace(f.Query); q != "" {
		args = append(args, q)
		qIdx := len(args)
		args = append(args, "%"+q+"%")
		likeIdx := len(args)
		where = append(where, fmt.Sprintf(`(
			to_tsvector('english', m.subject || ' ' || m.from_name || ' ' || m.from_email || ' ' || m.snippet)
			@@ plainto_tsquery('english', $%d)
			OR m.subject ILIKE $%d
			OR m.from_name ILIKE $%d
			OR m.from_email ILIKE $%d
			OR m.snippet ILIKE $%d
		)`, qIdx, likeIdx, likeIdx, likeIdx, likeIdx))
	}

	args = append(args, limit, offset)
	limitIdx := len(args) - 1
	offsetIdx := len(args)

	sqlQuery := fmt.Sprintf(`
		SELECT
			m.id, m.account_id, a.email, m.folder, m.uid_validity, m.imap_uid,
			m.message_id, m.in_reply_to, m.thread_key, m.from_email, m.from_name,
			m.to_addrs, m.cc_addrs, m.subject, m.snippet, m.date_utc,
			m.seen, m.flagged, m.has_attachments, m.is_newsletter,
			m.list_unsubscribe_url, m.list_unsubscribe_post, m.archived,
			m.snoozed_until, m.raw_size, m.synced_at,
			coalesce(sd.decision, '')
		FROM mail_messages m
		JOIN mail_accounts a ON a.id = m.account_id
		LEFT JOIN mail_sender_decisions sd
		  ON sd.workspace_id = m.workspace_id
		 AND sd.user_id = m.user_id
		 AND sd.sender_email = lower(m.from_email)
		WHERE %s
		ORDER BY m.date_utc DESC, m.imap_uid DESC
		LIMIT $%d OFFSET $%d`,
		strings.Join(where, " AND "), limitIdx, offsetIdx,
	)

	rows, err := s.Pool.Query(ctx, sqlQuery, args...)
	if err != nil {
		return nil, err
	}
	defer rows.Close()

	out := []MessageItem{}
	for rows.Next() {
		item, err := scanMessageItem(rows)
		if err != nil {
			return nil, err
		}
		out = append(out, item)
	}
	if err := rows.Err(); err != nil {
		return nil, err
	}

	// Attach active/due follow-ups to matching messages.
	if len(out) > 0 {
		s.attachActiveFollowups(ctx, ws, user, out)
	}
	return out, nil
}

func scanMessageItem(row pgx.Row) (MessageItem, error) {
	var m MessageItem
	var uidVal, imapUID int64
	var toRaw, ccRaw []byte
	err := row.Scan(
		&m.ID, &m.AccountID, &m.AccountEmail, &m.Folder, &uidVal, &imapUID,
		&m.MessageID, &m.InReplyTo, &m.ThreadKey, &m.FromEmail, &m.FromName,
		&toRaw, &ccRaw, &m.Subject, &m.Snippet, &m.DateUTC,
		&m.Seen, &m.Flagged, &m.HasAttachments, &m.IsNewsletter,
		&m.ListUnsubscribeURL, &m.ListUnsubscribePost, &m.Archived,
		&m.SnoozedUntil, &m.RawSize, &m.SyncedAt,
		&m.SenderDecision,
	)
	if err != nil {
		return MessageItem{}, err
	}
	if uidVal > 0 {
		m.UIDValidity = uint32(uidVal)
	}
	if imapUID > 0 {
		m.IMAPUID = uint32(imapUID)
	}
	m.ToAddrs = decodeStringSlice(toRaw)
	m.CcAddrs = decodeStringSlice(ccRaw)
	return m, nil
}

func decodeStringSlice(raw []byte) []string {
	if len(raw) == 0 {
		return []string{}
	}
	var out []string
	if err := json.Unmarshal(raw, &out); err != nil || out == nil {
		return []string{}
	}
	return out
}

func (s *Service) attachActiveFollowups(ctx context.Context, ws, user uuid.UUID, items []MessageItem) {
	rows, err := s.Pool.Query(ctx,
		`SELECT `+followupSelectCols+`
		 FROM mail_followups
		 WHERE workspace_id = $1 AND user_id = $2 AND status IN ('active', 'due')
		 ORDER BY due_at ASC`,
		ws, user,
	)
	if err != nil {
		return
	}
	defer rows.Close()

	var active []Followup
	for rows.Next() {
		f, err := scanFollowup(rows)
		if err == nil {
			active = append(active, f)
		}
	}
	if len(active) == 0 {
		return
	}
	for i := range items {
		m := &items[i]
		mID := NormalizeMessageID(m.MessageID)
		for j := range active {
			f := active[j]
			if mID != "" && f.MessageID != "" && NormalizeMessageID(f.MessageID) == mID {
				cp := f
				m.ActiveFollowup = &cp
				break
			}
			if m.ThreadKey != "" && f.ThreadKey != "" && m.ThreadKey == f.ThreadKey {
				cp := f
				m.ActiveFollowup = &cp
				break
			}
			if f.IMAPUID > 0 && f.IMAPUID == m.IMAPUID && strings.EqualFold(f.Folder, m.Folder) && (f.AccountID == nil || *f.AccountID == m.AccountID) {
				cp := f
				m.ActiveFollowup = &cp
				break
			}
		}
	}
}

// UpdateMessageState updates read/flag/archive/folder state in the local cache
// and performs a best-effort sync to IMAP.
func (s *Service) UpdateMessageState(ctx context.Context, ws, user, msgID uuid.UUID, patch MessageStatePatch) (MessageItem, error) {
	item, err := scanMessageItem(s.Pool.QueryRow(ctx,
		`SELECT
			m.id, m.account_id, a.email, m.folder, m.uid_validity, m.imap_uid,
			m.message_id, m.in_reply_to, m.thread_key, m.from_email, m.from_name,
			m.to_addrs, m.cc_addrs, m.subject, m.snippet, m.date_utc,
			m.seen, m.flagged, m.has_attachments, m.is_newsletter,
			m.list_unsubscribe_url, m.list_unsubscribe_post, m.archived,
			m.snoozed_until, m.raw_size, m.synced_at,
			coalesce(sd.decision, '')
		 FROM mail_messages m
		 JOIN mail_accounts a ON a.id = m.account_id
		 LEFT JOIN mail_sender_decisions sd
		   ON sd.workspace_id = m.workspace_id
		  AND sd.user_id = m.user_id
		  AND sd.sender_email = lower(m.from_email)
		 WHERE m.id = $1 AND m.workspace_id = $2 AND m.user_id = $3`,
		msgID, ws, user,
	))
	if errors.Is(err, pgx.ErrNoRows) {
		return MessageItem{}, fmt.Errorf("mail message: %w", apperr.ErrNotFound)
	}
	if err != nil {
		return MessageItem{}, err
	}

	origFolder := item.Folder
	seen := item.Seen
	if patch.Seen != nil {
		seen = *patch.Seen
	}
	flagged := item.Flagged
	if patch.Flagged != nil {
		flagged = *patch.Flagged
	}
	archived := item.Archived
	if patch.Archived != nil {
		archived = *patch.Archived
	}
	targetFolder := item.Folder
	if patch.MoveToFolder != nil && strings.TrimSpace(*patch.MoveToFolder) != "" {
		targetFolder = strings.TrimSpace(*patch.MoveToFolder)
	}

	if _, err := s.Pool.Exec(ctx,
		`UPDATE mail_messages
		 SET seen = $1, flagged = $2, archived = $3, folder = $4, synced_at = now()
		 WHERE id = $5 AND workspace_id = $6 AND user_id = $7`,
		seen, flagged, archived, targetFolder, msgID, ws, user,
	); err != nil {
		return MessageItem{}, err
	}

	item.Seen = seen
	item.Flagged = flagged
	item.Archived = archived
	item.Folder = targetFolder

	// Best-effort IMAP propagation.
	if item.IMAPUID > 0 && (patch.Seen != nil || patch.Flagged != nil || targetFolder != origFolder) {
		if acct, err := s.getAccountOwnedByID(ctx, ws, user, item.AccountID); err == nil {
			if creds, err := s.accountCredentials(acct); err == nil {
				if ic, err := s.dialIMAP(ctx, creds); err == nil {
					defer ic.Close()
					if patch.Seen != nil || patch.Flagged != nil {
						if sc, ok := ic.(SyncClient); ok {
							if err := sc.SetMessageFlags(ctx, origFolder, item.IMAPUID, patch.Seen, patch.Flagged); err != nil {
								s.logger().Warn("best-effort imap set flags failed", "err", err, "uid", item.IMAPUID)
							}
						}
					}
					if targetFolder != origFolder {
						if err := ic.MoveByUID(ctx, origFolder, []uint32{item.IMAPUID}, targetFolder); err != nil {
							s.logger().Warn("best-effort imap move failed", "err", err, "uid", item.IMAPUID, "target", targetFolder)
						}
					}
				}
			}
		}
	}

	return item, nil
}

// --- Sender Screener & Newsletter Rollup & RFC 8058 Unsubscribe ---

// SenderDecision records a user's screening or unsubscribe decision for a sender.
type SenderDecision struct {
	ID          uuid.UUID `json:"id"`
	SenderEmail string    `json:"sender_email"`
	Decision    string    `json:"decision"`
	Note        string    `json:"note"`
	UpdatedAt   time.Time `json:"updated_at"`
}

// ListSenderDecisions returns all saved sender screening decisions for the user.
func (s *Service) ListSenderDecisions(ctx context.Context, ws, user uuid.UUID) ([]SenderDecision, error) {
	rows, err := s.Pool.Query(ctx,
		`SELECT id, sender_email, decision, note, updated_at
		 FROM mail_sender_decisions
		 WHERE workspace_id = $1 AND user_id = $2
		 ORDER BY updated_at DESC, sender_email ASC`,
		ws, user,
	)
	if err != nil {
		return nil, err
	}
	defer rows.Close()

	out := []SenderDecision{}
	for rows.Next() {
		var d SenderDecision
		if err := rows.Scan(&d.ID, &d.SenderEmail, &d.Decision, &d.Note, &d.UpdatedAt); err != nil {
			return nil, err
		}
		out = append(out, d)
	}
	return out, rows.Err()
}

// SetSenderDecision records or updates a sender screening decision
// (allow, newsletter, screen_out, or unsubscribed).
func (s *Service) SetSenderDecision(ctx context.Context, ws, user uuid.UUID, email, decision, note string) (SenderDecision, error) {
	normEmail := NormalizeEmail(email)
	if len(normEmail) < 3 || len(normEmail) > 320 || !strings.Contains(normEmail, "@") {
		return SenderDecision{}, apperr.Invalid("sender_email", "a valid sender email address is required")
	}
	dec := strings.ToLower(strings.TrimSpace(decision))
	switch dec {
	case SenderDecisionAllow, SenderDecisionNewsletter, SenderDecisionScreenOut, SenderDecisionUnsubscribed:
	default:
		return SenderDecision{}, apperr.Invalid("decision", "must be allow, newsletter, screen_out, or unsubscribed")
	}

	var out SenderDecision
	err := s.Pool.QueryRow(ctx,
		`INSERT INTO mail_sender_decisions (workspace_id, user_id, sender_email, decision, note, updated_at)
		 VALUES ($1, $2, $3, $4, $5, now())
		 ON CONFLICT (workspace_id, user_id, sender_email) DO UPDATE SET
			decision   = EXCLUDED.decision,
			note       = EXCLUDED.note,
			updated_at = now()
		 RETURNING id, sender_email, decision, note, updated_at`,
		ws, user, normEmail, dec, strings.TrimSpace(note),
	).Scan(&out.ID, &out.SenderEmail, &out.Decision, &out.Note, &out.UpdatedAt)
	if err != nil {
		return SenderDecision{}, err
	}
	return out, nil
}

// NewsletterSenderGroup groups newsletter messages from one sender with stats
// and RFC 8058 unsubscribe metadata.
type NewsletterSenderGroup struct {
	SenderEmail         string        `json:"sender_email"`
	SenderName          string        `json:"sender_name"`
	MessageCount        int           `json:"message_count"`
	UnreadCount         int           `json:"unread_count"`
	LatestDate          time.Time     `json:"latest_date"`
	LatestSubject       string        `json:"latest_subject"`
	ListUnsubscribeURL  string        `json:"list_unsubscribe_url"`
	ListUnsubscribePost string        `json:"list_unsubscribe_post"`
	OneClickSupported   bool          `json:"one_click_supported"`
	Decision            string        `json:"decision,omitempty"`
	Messages            []MessageItem `json:"messages"`
}

// NewsletterDigest is the rolled-up newsletter digest view.
type NewsletterDigest struct {
	TotalMessages int                     `json:"total_messages"`
	TotalSenders  int                     `json:"total_senders"`
	Groups        []NewsletterSenderGroup `json:"groups"`
}

// GetNewsletterDigest returns grouped newsletter messages, sender statistics,
// and unsubscribe metadata.
func (s *Service) GetNewsletterDigest(ctx context.Context, ws, user uuid.UUID, limit int) (NewsletterDigest, error) {
	if limit <= 0 {
		limit = 100
	}
	if limit > 200 {
		limit = 200
	}
	msgs, err := s.ListMessages(ctx, ws, user, ListMessagesFilter{
		NewslettersOnly: true,
		IncludeArchived: false,
		Limit:           limit,
	})
	if err != nil {
		return NewsletterDigest{}, err
	}

	bySender := map[string]*NewsletterSenderGroup{}
	for _, m := range msgs {
		key := NormalizeEmail(m.FromEmail)
		if key == "" {
			continue
		}
		g, ok := bySender[key]
		if !ok {
			g = &NewsletterSenderGroup{
				SenderEmail:   key,
				SenderName:    m.FromName,
				LatestDate:    m.DateUTC,
				LatestSubject: m.Subject,
				Decision:      m.SenderDecision,
			}
			bySender[key] = g
		}
		g.MessageCount++
		if !m.Seen {
			g.UnreadCount++
		}
		if m.DateUTC.After(g.LatestDate) {
			g.LatestDate = m.DateUTC
			g.LatestSubject = m.Subject
		}
		if g.SenderName == "" && m.FromName != "" {
			g.SenderName = m.FromName
		}
		if g.ListUnsubscribeURL == "" && m.ListUnsubscribeURL != "" {
			g.ListUnsubscribeURL = m.ListUnsubscribeURL
		}
		if g.ListUnsubscribePost == "" && m.ListUnsubscribePost != "" {
			g.ListUnsubscribePost = m.ListUnsubscribePost
		}
		g.OneClickSupported = g.ListUnsubscribeURL != "" && isRFC8058OneClick(g.ListUnsubscribePost)
		g.Messages = append(g.Messages, m)
	}

	groups := make([]NewsletterSenderGroup, 0, len(bySender))
	for _, g := range bySender {
		groups = append(groups, *g)
	}
	sort.Slice(groups, func(i, j int) bool {
		if !groups[i].LatestDate.Equal(groups[j].LatestDate) {
			return groups[i].LatestDate.After(groups[j].LatestDate)
		}
		return groups[i].SenderEmail < groups[j].SenderEmail
	})

	return NewsletterDigest{
		TotalMessages: len(msgs),
		TotalSenders:  len(groups),
		Groups:        groups,
	}, nil
}

func isRFC8058OneClick(postHeader string) bool {
	return strings.Contains(strings.ToLower(postHeader), "list-unsubscribe=one-click")
}

// UnsubscribeResult describes the outcome of validating or executing an
// unsubscribe action.
type UnsubscribeResult struct {
	SenderEmail string `json:"sender_email"`
	Method      string `json:"method"` // "one_click_post", "mailto", "link", "dry_run"
	URL         string `json:"url"`
	OneClick    bool   `json:"one_click"`
	Executed    bool   `json:"executed"`
	StatusCode  int    `json:"status_code,omitempty"`
	Decision    string `json:"decision,omitempty"`
	Note        string `json:"note"`
}

var (
	cgnatPrefix = netip.MustParsePrefix("100.64.0.0/10")
	ulaPrefix   = netip.MustParsePrefix("fc00::/7")
)

func isBlockedUnsubscribeIP(ip net.IP) bool {
	if ip == nil {
		return true
	}
	addr, ok := netip.AddrFromSlice(ip)
	if !ok {
		return true
	}
	addr = addr.Unmap()
	if addr.IsLoopback() ||
		addr.IsPrivate() ||
		addr.IsLinkLocalUnicast() ||
		addr.IsLinkLocalMulticast() ||
		addr.IsMulticast() ||
		addr.IsUnspecified() ||
		!addr.IsGlobalUnicast() {
		return true
	}
	if cgnatPrefix.Contains(addr) || ulaPrefix.Contains(addr) {
		return true
	}
	return false
}

// ValidateUnsubscribeURL enforces HTTPS-only (or mailto:) and blocks loopback,
// private RFC1918, link-local, CGNAT, and cloud metadata destinations against SSRF.
func ValidateUnsubscribeURL(rawURL string) (*url.URL, error) {
	rawURL = strings.TrimSpace(rawURL)
	if rawURL == "" {
		return nil, apperr.Invalid("unsubscribe_url", "unsubscribe URL is required")
	}
	u, err := url.Parse(rawURL)
	if err != nil {
		return nil, apperr.Invalid("unsubscribe_url", "invalid URL: %s", err.Error())
	}
	scheme := strings.ToLower(u.Scheme)
	if scheme == "mailto" {
		if strings.TrimSpace(u.Opaque) == "" {
			return nil, apperr.Invalid("unsubscribe_url", "invalid mailto address")
		}
		return u, nil
	}
	if scheme != "https" {
		return nil, apperr.Invalid("unsubscribe_url", "only https:// or mailto: unsubscribe URLs are permitted")
	}
	host := strings.ToLower(strings.TrimSpace(u.Hostname()))
	if host == "" {
		return nil, apperr.Invalid("unsubscribe_url", "URL host is required")
	}
	if host == "localhost" ||
		strings.HasSuffix(host, ".localhost") ||
		strings.HasSuffix(host, ".local") ||
		strings.HasSuffix(host, ".internal") ||
		host == "metadata.google.internal" {
		return nil, apperr.Invalid("unsubscribe_url", "blocked private or local host %q", host)
	}
	if ip := net.ParseIP(host); ip != nil {
		if isBlockedUnsubscribeIP(ip) {
			return nil, apperr.Invalid("unsubscribe_url", "blocked private, loopback, or metadata IP %q", host)
		}
	}
	return u, nil
}

func newSSRFSafeHTTPClient() *http.Client {
	dialer := &net.Dialer{Timeout: 8 * time.Second}
	transport := &http.Transport{
		DialContext: func(ctx context.Context, network, addr string) (net.Conn, error) {
			host, port, err := net.SplitHostPort(addr)
			if err != nil {
				return nil, err
			}
			ips, err := net.DefaultResolver.LookupIPAddr(ctx, host)
			if err != nil {
				return nil, err
			}
			if len(ips) == 0 {
				return nil, fmt.Errorf("no IP addresses resolved for %q", host)
			}
			for _, ipAddr := range ips {
				if isBlockedUnsubscribeIP(ipAddr.IP) {
					return nil, apperr.Invalid("unsubscribe_url", "resolved IP %s is blocked", ipAddr.IP.String())
				}
			}
			return dialer.DialContext(ctx, network, net.JoinHostPort(ips[0].IP.String(), port))
		},
		TLSHandshakeTimeout: 8 * time.Second,
	}
	return &http.Client{
		Timeout:   10 * time.Second,
		Transport: transport,
		CheckRedirect: func(req *http.Request, via []*http.Request) error {
			if len(via) >= 3 {
				return errors.New("too many redirects")
			}
			if _, err := ValidateUnsubscribeURL(req.URL.String()); err != nil {
				return err
			}
			return nil
		},
	}
}

// UnsubscribeSender validates an unsubscribe target (with SSRF protection),
// optionally executes RFC 8058 one-click POST when dryRun is false and
// List-Unsubscribe-Post is present, and records the sender as unsubscribed.
func (s *Service) UnsubscribeSender(ctx context.Context, ws, user uuid.UUID, senderEmail, unsubscribeURL, unsubscribePost string, dryRun bool) (UnsubscribeResult, error) {
	normEmail := NormalizeEmail(senderEmail)
	if normEmail == "" || !strings.Contains(normEmail, "@") {
		return UnsubscribeResult{}, apperr.Invalid("sender_email", "a valid sender email address is required")
	}

	unsubscribeURL = strings.TrimSpace(unsubscribeURL)
	unsubscribePost = strings.TrimSpace(unsubscribePost)
	if unsubscribeURL == "" {
		// Look up the latest cached message from this sender for unsubscribe headers.
		_ = s.Pool.QueryRow(ctx,
			`SELECT list_unsubscribe_url, list_unsubscribe_post
			 FROM mail_messages
			 WHERE workspace_id = $1 AND user_id = $2 AND lower(from_email) = $3 AND list_unsubscribe_url <> ''
			 ORDER BY date_utc DESC
			 LIMIT 1`,
			ws, user, normEmail,
		).Scan(&unsubscribeURL, &unsubscribePost)
	}

	parsed, err := ValidateUnsubscribeURL(unsubscribeURL)
	if err != nil {
		return UnsubscribeResult{}, err
	}

	oneClick := strings.EqualFold(parsed.Scheme, "https") && isRFC8058OneClick(unsubscribePost)
	res := UnsubscribeResult{
		SenderEmail: normEmail,
		URL:         parsed.String(),
		OneClick:    oneClick,
	}

	if strings.EqualFold(parsed.Scheme, "mailto") {
		res.Method = "mailto"
		res.Note = "Sender uses mailto unsubscribe; send an unsubscribe email or confirm in Mail."
		if !dryRun {
			if _, err := s.SetSenderDecision(ctx, ws, user, normEmail, SenderDecisionUnsubscribed, "mailto unsubscribe"); err != nil {
				return UnsubscribeResult{}, err
			}
			res.Decision = SenderDecisionUnsubscribed
		}
		return res, nil
	}

	if dryRun {
		res.Method = "dry_run"
		if oneClick {
			res.Note = "Validated RFC 8058 one-click HTTPS unsubscribe endpoint (dry run; no external request sent)."
		} else {
			res.Note = "Validated HTTPS unsubscribe link (dry run; no external request sent)."
		}
		return res, nil
	}

	if !oneClick {
		res.Method = "link"
		res.Note = "Sender does not advertise RFC 8058 one-click POST; open the validated HTTPS link manually."
		if _, err := s.SetSenderDecision(ctx, ws, user, normEmail, SenderDecisionUnsubscribed, "unsubscribe link recorded"); err != nil {
			return UnsubscribeResult{}, err
		}
		res.Decision = SenderDecisionUnsubscribed
		return res, nil
	}

	req, err := http.NewRequestWithContext(ctx, http.MethodPost, parsed.String(), strings.NewReader("List-Unsubscribe=One-Click"))
	if err != nil {
		return UnsubscribeResult{}, err
	}
	req.Header.Set("Content-Type", "application/x-www-form-urlencoded")
	req.Header.Set("User-Agent", "VesperMail/1.0")

	client := newSSRFSafeHTTPClient()
	resp, err := client.Do(req)
	if err != nil {
		return UnsubscribeResult{}, fmt.Errorf("rfc8058 unsubscribe post: %w", err)
	}
	defer resp.Body.Close()
	_, _ = io.Copy(io.Discard, io.LimitReader(resp.Body, 4096))

	res.Method = "one_click_post"
	res.Executed = true
	res.StatusCode = resp.StatusCode
	if resp.StatusCode < 200 || resp.StatusCode >= 300 {
		return res, fmt.Errorf("unsubscribe endpoint returned HTTP %d", resp.StatusCode)
	}

	if _, err := s.SetSenderDecision(ctx, ws, user, normEmail, SenderDecisionUnsubscribed, "RFC 8058 one-click POST"); err != nil {
		return UnsubscribeResult{}, err
	}
	res.Decision = SenderDecisionUnsubscribed
	res.Note = fmt.Sprintf("RFC 8058 one-click unsubscribe succeeded (HTTP %d).", resp.StatusCode)
	return res, nil
}
