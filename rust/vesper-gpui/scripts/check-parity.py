"""Catch changes to the Swift reference inventory. This checks scope, not UI behavior."""
import re
from collections import Counter
from pathlib import Path

root = Path(__file__).resolve().parents[1]
# The Swift NativeRouteRegistry.standard routes at 572d312c2, before NativeRoutes.swift was deleted.
routes = [
    "/native-debug", "/native-debug/markdown", "/native-debug/scenes", "/native-debug/embeds",
    "/native-debug/:id", "/home", "/inbox", "/mission", "/library", "/pdf", "/desktops/:id",
    "/desktops", "/http", "/recorder", "/evals", "/prs/:owner/:repo/:number", "/prs",
    "/war-room/:id", "/war-room", "/learn", "/learn/:id", "/scheduled", "/reports", "/costs",
    "/artifacts/:id/review", "/artifacts/:id", "/knowledge", "/knowledge/graph",
    "/knowledge/connect", "/knowledge/bases", "/knowledge/bases/:id",
    "/knowledge/attachments/:id", "/knowledge/:id", "/knowledge/:id/*", "/wiki", "/wiki/*",
    "/workflows", "/workflows/runs/:id", "/workflows/:id", "/chat", "/chat/:id", "/spaces",
    "/spaces/new", "/spaces/:id", "/", "/setup", "/apps", "/apps/designs", "/apps/designs/:id",
    "/present/designs/:id", "/apps/:slug", "/print/knowledge/:id", "/print/artifacts/:id",
]
inventory = (root / "PARITY.md").read_text()
covered = re.findall(r' +\x60(/[^\x60 ]*)\x60', inventory)
if not routes or Counter(routes) != Counter(covered):
    raise SystemExit(f"Review routes. Expected {Counter(routes) - Counter(covered)}, "
                     f"unexpected {Counter(covered) - Counter(routes)}")

# Final SettingsView.swift order at 697795fb, before removing the SwiftUI target.
expected = [
    "You",
    "Appearance",
    "Memory",
    "Prompt Templates",
    "Personas",
    "Credentials & API Secrets",
    "Connectors & Plugins",
    "Mail Butler",
    "Calendar & Reminders",
    "Messaging Bridge",
    "Repositories",
    "Workspace",
    "Local & Offline Models",
    "Runners",
    "Spaces",
    "Sign-in",
    "General",
    "Notifications",
    "Shortcuts",
    "Files & Links",
    "Terminal & Editor",
    "Power & Stack",
    "Backups",
    "Security",
    "iPhone Companion",
    "Updates",
]
# Panes added after the cutover. Listing each one keeps an addition deliberate,
# while the Swift panes must still all be present and in their original order.
gpui_only = {"Wisps"}
gpui = (root / "src/shell/hub/tools/settings.rs").read_text()
panes = gpui.split("const PANES:", 1)[1].split("];", 1)[0]
actual = re.findall(r'\("[^"]+",\s*"([^"]+)"', panes)
reference = [label for label in actual if label not in gpui_only]
if not expected or reference != expected or not gpui_only <= set(actual):
    raise SystemExit(f"Review Settings labels and order.\nSwift {expected}\nGPUI {actual}\n"
                     f"GPUI-only {sorted(gpui_only)}")
print(f"Inventory covers {len(routes)} Swift routes. {len(expected)} Settings labels match in order, "
      f"plus {len(gpui_only)} GPUI-only.")
