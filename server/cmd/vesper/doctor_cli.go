package main

import (
	"context"
	"encoding/json"
	"flag"
	"fmt"
	"os"
	"strings"
	"time"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5/pgxpool"

	"github.com/liamphmurphy/vesper/server/internal/db"
	"github.com/liamphmurphy/vesper/server/internal/doctor"
	"github.com/liamphmurphy/vesper/server/internal/heartbeat"
	"github.com/liamphmurphy/vesper/server/internal/msgbridge"
	"github.com/liamphmurphy/vesper/server/internal/packs"
)

func runDoctor(ctx context.Context, args []string) error {
	fs := flag.NewFlagSet("doctor", flag.ContinueOnError)
	asJSON := fs.Bool("json", false, "output JSON report")
	repair := fs.String("repair", "", "optional safe repair action (reseed_defaults|sync_needs_you|run_heartbeat|refresh_network)")
	if err := fs.Parse(args); err != nil {
		return err
	}

	var pool *pgxpool.Pool
	var wsID uuid.UUID
	if dbURL := strings.TrimSpace(os.Getenv("DATABASE_URL")); dbURL != "" {
		dctx, cancel := context.WithTimeout(ctx, 5*time.Second)
		p, err := db.Open(dctx, dbURL)
		cancel()
		if err == nil {
			pool = p
			defer pool.Close()
			_ = pool.QueryRow(ctx, `SELECT id FROM workspaces ORDER BY created_at ASC LIMIT 1`).Scan(&wsID)
		}
	}

	var bridge *msgbridge.Service
	var hb *heartbeat.Service
	if pool != nil {
		bridge = msgbridge.NewService(pool)
		hb = heartbeat.NewService(pool, bridge)
	}
	svc := doctor.NewService(pool, bridge, hb)

	var rep doctor.Report
	if strings.TrimSpace(*repair) != "" {
		var msg string
		var err error
		rep, msg, err = svc.Repair(ctx, wsID, *repair)
		if err != nil {
			return err
		}
		if !*asJSON && msg != "" {
			fmt.Println("Repair:", msg)
		}
	} else {
		rep = svc.Run(ctx, wsID)
	}

	if *asJSON {
		out, err := doctor.FormatJSON(rep)
		if err != nil {
			return err
		}
		fmt.Println(out)
		return nil
	}
	fmt.Print(doctor.FormatText(rep))
	return nil
}

func runPackCLI(args []string) error {
	if len(args) < 2 || args[0] != "inspect" {
		return fmt.Errorf("usage: vesper pack inspect <path/to/vesper-pack.json>")
	}
	raw, err := os.ReadFile(args[1])
	if err != nil {
		return fmt.Errorf("read pack %s: %w", args[1], err)
	}
	var p packs.Pack
	if err := json.Unmarshal(raw, &p); err != nil {
		return fmt.Errorf("parse pack JSON: %w", err)
	}
	rep := packs.Inspect(p, packs.ExistingInventory{})
	out, err := json.MarshalIndent(rep, "", "  ")
	if err != nil {
		return err
	}
	fmt.Println(string(out))
	if !rep.SafeToInstall {
		return fmt.Errorf("pack %q failed static safety or validation inspection", p.Slug)
	}
	return nil
}
