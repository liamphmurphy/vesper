"""Catch changes to the Swift reference inventory. This checks scope, not UI behavior."""
import re
from collections import Counter
from pathlib import Path

root = Path(__file__).resolve().parents[1]
swift = root.parents[1] / "macos/Sources"
registry = (swift / "VesperCore/Model/NativeRoutes.swift").read_text()
routes = re.findall(r'NativeRoute\(\s*"([^"]+)"\s*,\s*\.\w+\s*\)', registry)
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
gpui = (root / "src/shell/hub/tools/settings.rs").read_text()
panes = gpui.split("const PANES:", 1)[1].split("];", 1)[0]
actual = re.findall(r'\("[^"]+",\s*"([^"]+)"', panes)
if not expected or actual != expected:
    raise SystemExit(f"Review Settings labels and order.\nSwift {expected}\nGPUI {actual}")
print(f"Inventory covers {len(routes)} Swift routes. {len(actual)} Settings labels match in order.")
