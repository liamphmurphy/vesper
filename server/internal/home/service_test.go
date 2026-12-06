package home_test

import (
	"context"
	"strings"
	"testing"
	"time"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/calendar"
	"github.com/liamphmurphy/vesper/server/internal/customapps"
	"github.com/liamphmurphy/vesper/server/internal/home"
	"github.com/liamphmurphy/vesper/server/internal/seed"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/testdb"
)

func TestBuildGreetingMatchesLensAndState(t *testing.T) {
	morning := time.Date(2026, 12, 5, 9, 18, 0, 0, time.UTC)
	nextEv := &home.EventSummary{
		Title:   "Standup",
		StartAt: time.Date(2026, 12, 5, 10, 0, 0, 0, time.UTC),
	}

	gAll := home.BuildGreeting("Liam Murphy", morning, home.LensAll, nextEv, home.Counts{ActiveRuns: 2, TotalWaiting: 4})
	if !strings.Contains(gAll.Headline, "Good morning, Liam") || !strings.Contains(gAll.Headline, "Standup at 10:00") {
		t.Fatalf("unexpected All headline: %+v", gAll)
	}
	if !strings.Contains(gAll.Tail, "2 runs are active") || !strings.Contains(gAll.Tail, "4 items need you") {
		t.Fatalf("unexpected All tail: %+v", gAll)
	}

	gEng := home.BuildGreeting("Liam", morning, home.LensEngineering, nextEv, home.Counts{ActiveRuns: 1, PendingPushes: 1})
	if !strings.Contains(gEng.Headline, "Ready to ship, Liam") || gEng.TailTone != "warning" {
		t.Fatalf("unexpected Engineering greeting: %+v", gEng)
	}

	evening := time.Date(2026, 12, 5, 18, 30, 0, 0, time.UTC)
	gPers := home.BuildGreeting("Liam", evening, home.LensPersonal, nil, home.Counts{TodayReminders: 2})
	if !strings.Contains(gPers.Headline, "Good evening, Liam") || !strings.Contains(gPers.Tail, "2 reminders due") {
		t.Fatalf("unexpected Personal greeting: %+v", gPers)
	}
}

func TestHomeServiceCardsLensFilteringAndCustomAppFeed(t *testing.T) {
	ctx := context.Background()
	pool := testdb.New(t)
	if _, err := seed.Run(ctx, pool, seed.Options{}); err != nil {
		t.Fatalf("seed: %v", err)
	}
	q := store.New(pool)
	u, err := q.GetLocalUser(ctx)
	if err != nil {
		t.Fatalf("local user: %v", err)
	}

	appsSvc := &customapps.Service{Pool: pool}
	t.Cleanup(appsSvc.Close)
	calSvc := &calendar.Service{Pool: pool}
	svc := &home.Service{
		Pool:       pool,
		Q:          q,
		CustomApps: appsSvc,
		Calendar:   calSvc,
	}

	// Create a Custom App with a personal native Home card.
	if _, err := appsSvc.Create(ctx, u.WorkspaceID, u.ID, customapps.CreateInput{
		Slug:     "budget-home",
		Name:     "Budget",
		Template: "blank",
		Files:    map[string]string{"app.tsx": "export default function App(){return null}\n"},
		Manifest: &customapps.Manifest{
			Entry: "app.tsx",
			HomeFeed: &customapps.HomeFeedSpec{
				Enabled:  true,
				Category: "personal",
				Kind:     "metric",
				Title:    "Monthly Budget",
				Accent:   "green",
				Priority: 70,
				Query:    "SELECT 'Rent due in 3 days' AS title, '$2,000' AS metric_value, '[1,2,3]' AS sparkline_json",
			},
		},
	}); err != nil {
		t.Fatalf("CreateApp: %v", err)
	}

	// Post one persona card (engineering) and verify upsert by source_id replaces it.
	ttl := 12.0
	c1, err := svc.PostCard(ctx, u.WorkspaceID, u.ID, home.PostCardInput{
		Source:      "persona",
		SourceID:    "judy-pr-check",
		SourceLabel: "Judy",
		Category:    "engineering",
		Kind:        "alert",
		Title:       "PR #824 needs review",
		Priority:    90,
		TTLHours:    &ttl,
	})
	if err != nil {
		t.Fatalf("PostCard c1: %v", err)
	}
	c2, err := svc.PostCard(ctx, u.WorkspaceID, u.ID, home.PostCardInput{
		Source:      "persona",
		SourceID:    "judy-pr-check",
		SourceLabel: "Judy",
		Category:    "engineering",
		Kind:        "alert",
		Title:       "PR #824 ready to push",
		Priority:    90,
		TTLHours:    &ttl,
	})
	if err != nil {
		t.Fatalf("PostCard upsert: %v", err)
	}
	if c1.ID != c2.ID || c2.Title != "PR #824 ready to push" {
		t.Fatalf("expected upsert in place, got c1=%+v c2=%+v", c1, c2)
	}

	now := time.Date(2026, 12, 5, 10, 0, 0, 0, time.UTC)

	// All lens sees both cards sorted by priority (90 before 70)
	sumAll, err := svc.Summary(ctx, u.WorkspaceID, u.ID, "Liam", home.LensAll, now)
	if err != nil {
		t.Fatalf("Summary all: %v", err)
	}
	if len(sumAll.Cards) != 2 || sumAll.Cards[0].Title != "PR #824 ready to push" || sumAll.Cards[1].MetricValue != "$2,000" {
		t.Fatalf("unexpected All cards: %+v", sumAll.Cards)
	}

	// Personal lens hides engineering card, keeps Custom App personal card
	sumPers, err := svc.Summary(ctx, u.WorkspaceID, u.ID, "Liam", home.LensPersonal, now)
	if err != nil {
		t.Fatalf("Summary personal: %v", err)
	}
	if len(sumPers.Cards) != 1 || sumPers.Cards[0].SourceSlug != "budget-home" {
		t.Fatalf("expected only budget-home in Personal lens, got: %+v", sumPers.Cards)
	}

	// Engineering lens hides personal card, keeps Judy's engineering card
	sumEng, err := svc.Summary(ctx, u.WorkspaceID, u.ID, "Liam", home.LensEngineering, now)
	if err != nil {
		t.Fatalf("Summary engineering: %v", err)
	}
	if len(sumEng.Cards) != 1 || sumEng.Cards[0].ID != c2.ID {
		t.Fatalf("expected only Judy card in Engineering lens, got: %+v", sumEng.Cards)
	}

	// Dismissing the stored card removes it from future summaries
	cardUUID, err := uuid.Parse(c2.ID)
	if err != nil {
		t.Fatalf("parse card id: %v", err)
	}
	if err := svc.DismissCard(ctx, u.WorkspaceID, u.ID, cardUUID); err != nil {
		t.Fatalf("DismissCard: %v", err)
	}
	sumAfter, err := svc.Summary(ctx, u.WorkspaceID, u.ID, "Liam", home.LensEngineering, now)
	if err != nil {
		t.Fatalf("Summary after dismiss: %v", err)
	}
	if len(sumAfter.Cards) != 0 {
		t.Fatalf("expected 0 engineering cards after dismiss, got: %+v", sumAfter.Cards)
	}
	var remainingCards int
	if err := pool.QueryRow(ctx, `SELECT count(*) FROM home_cards WHERE id = $1`, cardUUID).Scan(&remainingCards); err != nil {
		t.Fatalf("count home_cards: %v", err)
	}
	if remainingCards != 0 {
		t.Fatalf("expected dismissed home card to be deleted, found %d row(s)", remainingCards)
	}
}

func TestHomeSummaryExcludesClearedInboxNotifications(t *testing.T) {
	t.Parallel()
	ctx := context.Background()
	pool := testdb.New(t)
	if _, err := seed.Run(ctx, pool, seed.Options{Demo: true}); err != nil {
		t.Fatalf("seed: %v", err)
	}
	q := store.New(pool)
	u, err := q.GetLocalUser(ctx)
	if err != nil {
		t.Fatalf("local user: %v", err)
	}

	svc := &home.Service{Pool: pool, Q: q}
	now := time.Date(2026, 12, 6, 10, 0, 0, 0, time.UTC)

	if err := q.UpsertGitHubPRApproval(ctx, store.UpsertGitHubPRApprovalParams{
		WorkspaceID: u.WorkspaceID,
		Repository:  "acme/app",
		Number:      42,
		Title:       "Ship inbox check",
		Url:         "https://github.com/acme/app/pull/42",
		Approver:    "ana",
		ApprovedAt:  now.Add(-time.Hour),
	}); err != nil {
		t.Fatalf("seed pr approval: %v", err)
	}

	beforeRows, err := q.ListInbox(ctx, store.ListInboxParams{UserID: u.ID, WorkspaceID: u.WorkspaceID})
	if err != nil {
		t.Fatalf("ListInbox before: %v", err)
	}
	var openIDs []string
	for _, r := range beforeRows {
		if !r.Resolved {
			openIDs = append(openIDs, r.ID)
		}
	}
	if len(openIDs) == 0 {
		t.Fatal("expected seeded workspace to have open inbox notifications")
	}

	sumBefore, err := svc.Summary(ctx, u.WorkspaceID, u.ID, "Liam", home.LensAll, now)
	if err != nil {
		t.Fatalf("Summary before: %v", err)
	}
	inboxBefore := 0
	for _, item := range sumBefore.WaitingItems {
		if item.Kind == "inbox" {
			inboxBefore++
		}
	}
	if inboxBefore == 0 {
		t.Fatalf("expected inbox notifications in Home waiting_items before clear, got: %+v", sumBefore.WaitingItems)
	}

	// Clearing all open inbox items must remove them from ListInbox and Home's Waiting for you list.
	if err := q.ReadInboxItems(ctx, store.ReadInboxItemsParams{UserID: u.ID, ItemIds: openIDs}); err != nil {
		t.Fatalf("ReadInboxItems: %v", err)
	}

	afterRows, err := q.ListInbox(ctx, store.ListInboxParams{UserID: u.ID, WorkspaceID: u.WorkspaceID})
	if err != nil {
		t.Fatalf("ListInbox after: %v", err)
	}
	clearedSet := make(map[string]struct{}, len(openIDs))
	for _, id := range openIDs {
		clearedSet[id] = struct{}{}
	}
	for _, r := range afterRows {
		if _, wasCleared := clearedSet[r.ID]; wasCleared {
			t.Fatalf("cleared notification %q still returned by ListInbox (read=%v resolved=%v)", r.ID, r.Read, r.Resolved)
		}
	}

	sumAfter, err := svc.Summary(ctx, u.WorkspaceID, u.ID, "Liam", home.LensAll, now)
	if err != nil {
		t.Fatalf("Summary after: %v", err)
	}
	for _, item := range sumAfter.WaitingItems {
		if item.Kind == "inbox" {
			t.Fatalf("cleared inbox notification %q (%s) still appears on Home waiting_items", item.TargetID, item.Title)
		}
	}
	if sumAfter.Counts.Approvals != sumAfter.Counts.PendingPushes {
		t.Fatalf("cleared inbox approvals still counted on Home: approvals=%d pending_pushes=%d", sumAfter.Counts.Approvals, sumAfter.Counts.PendingPushes)
	}
}
