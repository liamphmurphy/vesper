# Deploying Three-Plane Vesper on Bare Metal, systemd, NixOS, and Tailscale

Vesper separates state, compute, and user interfaces into three independent planes built from a single Rust binary (`vesper`):

| Plane | Process | Responsibilities | Network & Credentials |
| :--- | :--- | :--- | :--- |
| **Plane 1 — Control Plane** | `vesper serve` | PostgreSQL 17 catalog, content-addressed `BLOB_DIR` (`.cas/`), `SECRETS_KEY` vault, `/api/v1/*`, `/events` SSE, `/mcp` | Listens on `127.0.0.1:8000` behind Tailscale HTTPS (`tailscale serve`) |
| **Plane 2 — Compute Mesh** | `vesper runner` | Executes agent runs in rootless `bwrap` sandboxes, or directly on the machine as an explicit `host` node (microVMs and Apple Silicon `vm:mac` Virtualization.framework run through `vesper app`) | **Zero-DB** outbound WebSocket Node Link (`node.key`, `vrn_…` bearer token); never holds `DATABASE_URL` or `SECRETS_KEY` |
| **Plane 3 — Native Clients** | `Vesper.app`, `VesperCompanion`, `vesper-tui` | Native macOS/iOS shells and terminal client backed by local SQLite profile/snapshot stores | Revocable `vcd_…` device bearer tokens stored in OS Keychain |

---

## 1. Prerequisites & Secrets Preparation

1. **PostgreSQL 17** running locally on the control-plane host (`127.0.0.1:5432` or Unix socket).
2. **`SECRETS_KEY`** (32 random bytes, standard Base64):
   - **Fresh server:** generate once with `openssl rand -base64 32`.
   - **Migrating from an existing Mac:** open **Vesper → Settings → Backups → Move Instance to Remote Server…** and click **Copy This Mac's `SECRETS_KEY`** so your remote control plane can open existing sealed API keys, harness logins, and connector credentials without re-entering them.
3. **Tailscale HTTPS** (recommended): enable MagicDNS and HTTPS certificates in your tailnet admin console, then expose the loopback API over TLS:

```bash
sudo tailscale up
sudo tailscale serve --bg 8000
# Verify assigned FQDN, e.g. https://vesper.tailnet-name.ts.net
tailscale serve status
```

---

## 2. Plane 1: Control Plane (`vesper serve` on Bare-Metal systemd)

Create a dedicated system user, storage directories, PostgreSQL database, and `0600` environment file:

```bash
sudo useradd --system --home-dir /var/lib/vesper --create-home --shell /usr/sbin/nologin vesper
sudo install -d -m 0700 -o vesper -g vesper /var/lib/vesper/blobs /etc/vesper

sudo -u postgres createuser vesper
sudo -u postgres createdb -O vesper vesper
```

Write `/etc/vesper/serve.env` (`chmod 0600`, owned by `root:root`):

```ini
DATABASE_URL=postgres:///vesper?host=/run/postgresql
BLOB_DIR=/var/lib/vesper/blobs
BLOB_BUCKETS=artifacts,run-logs
API_ADDR=127.0.0.1:8000
PUBLIC_URL=https://vesper.tailnet-name.ts.net
WEB_URL=https://vesper.tailnet-name.ts.net
SECRETS_KEY=REPLACE_WITH_32_BYTE_BASE64_KEY
```

Install `/etc/systemd/system/vesper-serve.service`:

```ini
[Unit]
Description=Vesper Control Plane (Plane 1)
After=network-online.target postgresql.service tailscaled.service
Wants=network-online.target postgresql.service

[Service]
Type=simple
User=vesper
Group=vesper
EnvironmentFile=/etc/vesper/serve.env
WorkingDirectory=/var/lib/vesper
ExecStart=/usr/local/bin/vesper serve
ExecReload=/bin/kill -HUP $MAINPID
Restart=on-failure
RestartSec=3s

# Hardening
NoNewPrivileges=true
PrivateTmp=true
ProtectSystem=strict
ProtectHome=true
ReadWritePaths=/var/lib/vesper

[Install]
WantedBy=multi-user.target
```

Start the control plane, verify health, and claim the owner account:

```bash
sudo systemctl daemon-reload
sudo systemctl enable --now vesper-serve.service
sudo -u vesper env $(sudo cat /etc/vesper/serve.env | xargs) /usr/local/bin/vesper healthcheck
```

Open `https://vesper.tailnet-name.ts.net` once in a browser (or call `POST /api/v1/auth/setup`) to set your owner username and password.

---

## 3. Plane 2: Zero-DB Compute Runner Nodes (`vesper runner`)

Compute nodes connect **outbound** over HTTPS/WSS to Plane 1. They never require inbound firewall ports, `DATABASE_URL`, `BLOB_DIR` NFS mounts, or `SECRETS_KEY`.

### 3.1 Choose Sandbox Isolation Backend (Linux)

`RUNNER_BACKEND` must be set: a standalone `vesper runner` refuses to start when it is unset. On Linux it also refuses `microvm`: a standalone runner runs microVMs only on macOS (see section 5).

- **Rootless Bubblewrap (`RUNNER_BACKEND=bwrap`, or `auto` when `bwrap` is on `PATH`; recommended):**
  - Works on VPSes or hosts without `/dev/kvm` as long as `bwrap` (`bubblewrap`) and unprivileged user namespaces are available. The node advertises `bwrap` and serves sandboxed (microVM-class) turns.
- **Host node (`RUNNER_BACKEND=host`, explicit opt-in):**
  - Runs turns directly on the machine, with no sandbox, as the runner's user. The node advertises `host` and only receives turns that a person started in a chat set to run on their own machine (see the guide's "Running chats on your own machine (host)").
  - Install the harness CLIs (`claude`, `codex`, `agy`) on the runner's `PATH`.
- **`fake` (tests only):** needs `RUNNER_CLAUDE_BIN` and `RUNNER_CODEX_BIN` set to stand-in harnesses.

Set the same `RUNNER_BACKEND` when you run `vesper runner enroll`, so the node registers the matching backend.

### 3.2 Enroll the Compute Node

Mint a one-time `vre_…` enrollment token from the control-plane UI at `/` (under **Mint enrollment token** after signing in at `/sign-in`) or via owner API `POST /api/v1/runner-nodes/enrollment-tokens`, then redeem it into `/var/lib/vesper-runner/node.key` (`0600`):

```bash
sudo useradd --system --home-dir /var/lib/vesper-runner --create-home --groups kvm --shell /usr/sbin/nologin vesper-runner
sudo install -d -m 0700 -o vesper-runner -g vesper-runner /var/lib/vesper-runner

# Pass RUNNER_ENROLL_TOKEN via environment (never on CLI argv!)
sudo -u vesper-runner \
  RUNNER_ENROLL_TOKEN="vre_one_time_token_here" \
  RUNNER_BACKEND=bwrap \
  /usr/local/bin/vesper runner enroll \
    --server-url https://vesper.tailnet-name.ts.net \
    --data-dir /var/lib/vesper-runner \
    --name linux-01 \
    --slots 8
```

### 3.3 Run as a Hardened systemd Service

Install `/etc/systemd/system/vesper-runner.service`:

```ini
[Unit]
Description=Vesper Zero-DB Compute Runner Node (Plane 2)
After=network-online.target tailscaled.service
Wants=network-online.target

[Service]
Type=simple
User=vesper-runner
Group=vesper-runner
SupplementaryGroups=kvm
Environment=RUNNER_SERVER_URL=https://vesper.tailnet-name.ts.net
Environment=RUNNER_DATA_DIR=/var/lib/vesper-runner
Environment=RUNNER_BACKEND=bwrap
Environment=RUNNER_MAX_CONCURRENT=8
WorkingDirectory=/var/lib/vesper-runner
ExecStart=/usr/local/bin/vesper runner connect --server-url https://vesper.tailnet-name.ts.net --data-dir /var/lib/vesper-runner
ExecStop=/usr/local/bin/vesper runner drain --server-url https://vesper.tailnet-name.ts.net --data-dir /var/lib/vesper-runner --timeout-secs 25
TimeoutStopSec=35s
Restart=always
RestartSec=3s

NoNewPrivileges=true
PrivateTmp=true
ProtectSystem=strict
ProtectHome=true
ReadWritePaths=/var/lib/vesper-runner

[Install]
WantedBy=multi-user.target
```

> **Note:** On a single-box deployment where Plane 1 and Plane 2 share the same host, you can either run the zero-DB `vesper-runner.service` above (recommended for strict privilege separation) or set `RUNNER_BACKEND=bwrap` on `vesper serve` itself, which then runs turns on an in-process loopback Node Link runner bound to the local workspace. `vesper runner` always refuses `DATABASE_URL` and `SECRETS_KEY`; there is no database-backed runner mode.

---

## 4. Declarative NixOS Deployment

Below is a production NixOS configuration running Plane 1 (`vesper-serve`), PostgreSQL 17, Tailscale HTTPS, and a KVM-isolated Plane 2 compute node (`vesper-runner`) on one bare-metal NixOS host:

```nix
{ config, pkgs, lib, ... }:

let
  vesperBin = "/var/lib/vesper/bin/vesper"; # Or your flake package: inputs.vesper.packages.${pkgs.system}.vesper + "/bin/vesper"
  tailnetFqdn = "vesper.tailnet-name.ts.net";
in
{
  # Enable KVM + virtiofs + rootless bwrap tooling for Plane 2 sandboxes
  boot.kernelModules = [ "kvm-intel" ]; # Use "kvm-amd" on AMD EPYC / Ryzen
  environment.systemPackages = with pkgs; [
    cloud-hypervisor
    virtiofsd
    bubblewrap
    git
    tailscale
  ];

  # Tailscale mesh + HTTPS reverse proxy
  services.tailscale.enable = true;

  # PostgreSQL 17 for Plane 1 catalog
  services.postgresql = {
    enable = true;
    package = pkgs.postgresql_17;
    ensureDatabases = [ "vesper" ];
    ensureUsers = [
      {
        name = "vesper";
        ensureDBOwnership = true;
      }
    ];
  };

  users.groups.vesper = {};
  users.users.vesper = {
    isSystemUser = true;
    group = "vesper";
    home = "/var/lib/vesper";
    createHome = true;
  };

  users.groups.vesper-runner = {};
  users.users.vesper-runner = {
    isSystemUser = true;
    group = "vesper-runner";
    extraGroups = [ "kvm" ];
    home = "/var/lib/vesper-runner";
    createHome = true;
  };

  # Plane 1: Control Plane (`vesper serve`)
  # Place `SECRETS_KEY=...` in `/var/lib/vesper/secrets.env` (chmod 0400 root:root)
  systemd.services.vesper-serve = {
    description = "Vesper Control Plane";
    after = [ "network-online.target" "postgresql.service" "tailscaled.service" ];
    wants = [ "network-online.target" ];
    wantedBy = [ "multi-user.target" ];
    environment = {
      DATABASE_URL = "postgres:///vesper?host=/run/postgresql";
      BLOB_DIR = "/var/lib/vesper/blobs";
      BLOB_BUCKETS = "artifacts,run-logs";
      API_ADDR = "127.0.0.1:8000";
      PUBLIC_URL = "https://${tailnetFqdn}";
      WEB_URL = "https://${tailnetFqdn}";
    };
    serviceConfig = {
      User = "vesper";
      Group = "vesper";
      EnvironmentFile = "/var/lib/vesper/secrets.env";
      StateDirectory = "vesper";
      StateDirectoryMode = "0700";
      ExecStart = "${vesperBin} serve";
      Restart = "on-failure";
      RestartSec = "3s";
      NoNewPrivileges = true;
      PrivateTmp = true;
      ProtectSystem = "strict";
      ProtectHome = true;
    };
  };

  # Plane 2: Zero-DB Compute Node (`vesper runner connect`)
  # Run `vesper runner enroll` once to populate `/var/lib/vesper-runner/node.key`.
  systemd.services.vesper-runner = {
    description = "Vesper Compute Runner Node";
    after = [ "network-online.target" "vesper-serve.service" ];
    wants = [ "network-online.target" ];
    wantedBy = [ "multi-user.target" ];
    path = with pkgs; [ cloud-hypervisor virtiofsd bubblewrap git ];
    environment = {
      RUNNER_SERVER_URL = "https://${tailnetFqdn}";
      RUNNER_DATA_DIR = "/var/lib/vesper-runner";
      RUNNER_BACKEND = "bwrap";
      RUNNER_MAX_CONCURRENT = "8";
    };
    unitConfig.ConditionPathExists = "/var/lib/vesper-runner/node.key";
    serviceConfig = {
      User = "vesper-runner";
      Group = "vesper-runner";
      SupplementaryGroups = [ "kvm" ];
      StateDirectory = "vesper-runner";
      StateDirectoryMode = "0700";
      ExecStart = "${vesperBin} runner connect --server-url https://${tailnetFqdn} --data-dir /var/lib/vesper-runner";
      ExecStop = "${vesperBin} runner drain --server-url https://${tailnetFqdn} --data-dir /var/lib/vesper-runner --timeout-secs 25";
      Restart = "always";
      RestartSec = "3s";
      NoNewPrivileges = true;
      PrivateTmp = true;
      ProtectSystem = "strict";
      ProtectHome = true;
    };
  };
}
```

---

## 5. Attaching a macOS `vm:mac` Compute Node

Linux nodes handle standard Linux runs (`bwrap`), while Xcode, SwiftUI, and macOS UI verification runs (`vm:mac`) dispatch automatically to any enrolled Apple Silicon Mac node advertising `vm:mac` capabilities:

1. **From `Vesper.app` (easiest):** connect `Vesper.app` to your remote server profile and turn on **Contribute this Mac’s local runner** (with **Pause contributed local runner on battery** for laptops) under **Settings → General → Server profiles**. The app enrolls two nodes, as `vesper app` runs two locally: a microVM node (`mac-<name>-microvm`, each run in its own microVM) and a host node (`mac-<name>-host`, named after the Mac). Each chat's execution menu (microVM, Contained, Host) then picks between them. Their state and any error appear under the toggle; each node's log is `contributed-runners/<profile>/<microvm|host>/runner.log` in the app's data folder.
2. **Headless Mac mini / Mac Studio build node via CLI** (one node per `RUNNER_BACKEND`, each with its own `--data-dir` and `--node-id`):

```bash
export RUNNER_BACKEND=microvm   # or host
RUNNER_ENROLL_TOKEN="vre_one_time_token_here" \
  /Applications/Vesper.app/Contents/Resources/bin/vesper runner enroll \
    --server-url https://vesper.tailnet-name.ts.net \
    --data-dir "$HOME/Library/Application Support/vesper-runner" \
    --name studio-mac-node \
    --slots 4 \
    --ac-only

/Applications/Vesper.app/Contents/Resources/bin/vesper runner connect \
  --server-url https://vesper.tailnet-name.ts.net \
  --data-dir "$HOME/Library/Application Support/vesper-runner"
```

A microVM node with no database of its own runs each turn in the run's VM, records the turn's code changes, pushes its checkpoint to `refs/vesper/checkpoints/…` on `origin`, and runs `run_pr_gates` (stack inference and check execution) and branch push staging inside the run's VM, like other remote nodes (remote staged pushes wait for your approval on the push card rather than auto-pushing). The recipe's test services and playground join that `vesper app` starts beside a turn still need the server's database, so they don't run there.

Because the Mac connects outbound over WebSocket Node Link, playgrounds and preview ports started inside a run tunnel back through Plane 1 automatically without inbound port forwarding on your Mac.

---

## 6. Migrating an Existing Mac Instance (`vesper migrate --to`)

Moving years of chat history, Postgres tables, git bundles, Knowledge wiki attachments, and sealed secrets from a local Mac to a remote server uses **two-phase content-addressed cutover** (`/api/v1/instance/migrate/*`) so transfers resume cleanly across flaky WAN connections without buffering multi-GB archives in RAM.

### Option A: Native macOS Wizard (1-Click)

1. Ensure the remote `vesper serve` is configured with your Mac's `SECRETS_KEY` and reachable over HTTPS.
2. On your Mac, open **Vesper → Settings → Backups** and click **Move Instance to Remote Server…**.
3. Enter your remote URL (`https://vesper.tailnet-name.ts.net`), sign in with your remote **Owner Password** (which exchanges a revocable `vcd_…` owner device token) or paste an existing `vcd_…` token, and leave **Pre-sync blobs online first** enabled.
4. Once Phase A (CAS blobs) and Phase B (Postgres catalog commit) verify, click **Switch to Remote Server Profile**. Your Mac's local `~/Library/Application Support/vesper-desktop` directory remains completely untouched on disk for instant rollback.

### Option B: Two-Phase Headless CLI (`vesper migrate --to`)

1. Mint an owner `vcd_…` token against the target server:

```bash
curl -sS -X POST https://vesper.tailnet-name.ts.net/api/v1/auth/device-token \
  -H 'Content-Type: application/json' \
  -d '{"login":"owner","password":"YOUR_PASSWORD","device_name":"migrate-cli","platform":"desktop-owner"}'
```

2. **Phase A — Online CAS Blob Pre-Sync** (run while your local Vesper stays live; safe to interrupt and resume at any time via `.vesper-migrate-state.json`):

```bash
export VESPER_MIGRATE_TOKEN="vcd_..."
# On macOS desktop storage, VESPER_APP_DATA_DIR + SECRETS_KEY are discovered automatically;
# on a headless Linux source, export DATABASE_URL, BLOB_DIR, and SECRETS_KEY.
vesper migrate \
  --to https://vesper.tailnet-name.ts.net \
  --state-file .vesper-migrate-state.json \
  --blobs-only
```

3. **Phase B — Final Catalog Snapshot & Atomic Commit** (uploads only delta blobs written since Phase A, streams per-table chunks from a `REPEATABLE READ` snapshot, runs any newer target SQL migrations forward, and verifies every table row count and CAS digest):

```bash
vesper migrate \
  --to https://vesper.tailnet-name.ts.net \
  --state-file .vesper-migrate-state.json
# Add --replace if overwriting a non-empty remote workspace
```
