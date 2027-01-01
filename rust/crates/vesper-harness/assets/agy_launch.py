"""Install this turn's agy configuration, then run agy. Fail closed.

agy reads its permission rules, MCP servers and hooks from files under $HOME,
so an installing turn gets them written from .vesper-run/agy-config.json into
a fresh home that links everything else from the real one (isolated_home,
set on every installing config: host nodes run as the person, and writing
into their real ~/.gemini leaked the run-scoped policy hook). A policy hook an
older launcher leaked into the real home is removed. The MCP bearer token is
substituted from the environment so it is never written into the workspace.
Outside a container (the fake backend's stand-in) nothing is installed.
"""
import json
import os
import shutil
import sys
import tempfile


def write(path, data):
    os.makedirs(os.path.dirname(path), mode=0o700, exist_ok=True)
    fd, tmp = tempfile.mkstemp(dir=os.path.dirname(path))
    with os.fdopen(fd, "w") as f:
        json.dump(data, f, indent=2)
    os.chmod(tmp, 0o600)
    os.replace(tmp, path)


def load(path):
    try:
        with open(path) as f:
            value = json.load(f)
        return value if isinstance(value, dict) else {}
    except (OSError, ValueError):
        return {}


def link_except(src_dir, dst_dir, excluded):
    os.makedirs(dst_dir, mode=0o700, exist_ok=True)
    if not os.path.isdir(src_dir):
        return
    for entry in os.listdir(src_dir):
        if entry in excluded:
            continue
        src = os.path.join(src_dir, entry)
        dst = os.path.join(dst_dir, entry)
        if not os.path.exists(dst) and not os.path.islink(dst):
            os.symlink(src, dst)


CONVERSATION_STATE_DIRS = ("conversations", "brain", "implicit", "annotations")
CONVERSATION_STATE_FILES = (
    "conversation_summaries.db",
    "conversation_summaries.db-wal",
    "conversation_summaries.db-shm",
)


def isolate_home(real_home):
    iso_home = tempfile.mkdtemp(prefix="vesper-agy-home-")
    os.chmod(iso_home, 0o700)
    link_except(real_home, iso_home, {".gemini"})
    link_except(os.path.join(real_home, ".gemini"), os.path.join(iso_home, ".gemini"), {"antigravity-cli", "config"})
    real_cli = os.path.join(real_home, ".gemini", "antigravity-cli")
    iso_cli = os.path.join(iso_home, ".gemini", "antigravity-cli")
    for name in CONVERSATION_STATE_DIRS:
        os.makedirs(os.path.join(real_cli, name), mode=0o700, exist_ok=True)
    link_except(real_cli, iso_cli, {"settings.json", "mcp"})
    for name in CONVERSATION_STATE_FILES:
        src = os.path.join(real_cli, name)
        dst = os.path.join(iso_cli, name)
        if not os.path.exists(dst) and not os.path.islink(dst):
            os.symlink(src, dst)
    link_except(
        os.path.join(real_home, ".gemini", "config"),
        os.path.join(iso_home, ".gemini", "config"),
        {"mcp_config.json", "hooks.json"},
    )
    return iso_home


def policy_hook_timeout():
    # The policy hook may be held open for an approval: the wait plus 15 s.
    try:
        wait = int(os.environ.get("VESPER_POLICY_TIMEOUT_SECS", "").strip())
    except ValueError:
        wait = 0
    return wait + 15 if wait > 0 else 20


def install(cfg, home, base_home):
    token = os.environ.get(cfg["token_env"], "")
    # Settings: ours win; the permission lists are replaced, never merged, so a
    # stale allow rule can't outlive the policy this turn was given.
    settings_path = os.path.join(home, ".gemini", "antigravity-cli", "settings.json")
    base_settings_path = os.path.join(base_home, ".gemini", "antigravity-cli", "settings.json")
    settings = load(base_settings_path)
    settings.pop("modelProvider", None)
    settings.update(cfg["settings"])
    write(settings_path, settings)
    servers = json.loads(json.dumps(cfg["mcp_servers"]).replace("{{token}}", token))
    write(os.path.join(home, ".gemini", "config", "mcp_config.json"), {"mcpServers": servers})
    hooks_path = os.path.join(home, ".gemini", "config", "hooks.json")
    base_hooks_path = os.path.join(base_home, ".gemini", "config", "hooks.json")
    hooks = load(base_hooks_path)
    policy_hook = {
        "enabled": True,
        "PreToolUse": [{"matcher": "*", "hooks": [{"command": cfg["hook_command"], "timeout": policy_hook_timeout()}]}],
    }
    # In ACP mode, agy resolves session/prompt with end_turn as soon as the model
    # yields even when a background run_command is still running; the Stop hook
    # holds the turn open until background tasks finish and wake the model up.
    # PreInvocation and PostInvocation also poll Vesper for pending mid-turn
    # steers and inject them as userMessage steps without aborting the turn.
    if os.environ.get("VESPER_AGY_ACP") == "1":
        policy_hook["PreInvocation"] = [{"command": cfg["hook_command"], "timeout": 10}]
        policy_hook["PostInvocation"] = [{"command": cfg["hook_command"], "timeout": 10}]
        policy_hook["Stop"] = [{"command": cfg["hook_command"], "timeout": 300}]
    hooks["vesper-policy"] = policy_hook
    write(hooks_path, hooks)


def scrub_leaked_policy_hook(real_home):
    path = os.path.join(real_home, ".gemini", "config", "hooks.json")
    hooks = load(path)
    if "vesper-policy" not in hooks:
        return
    del hooks["vesper-policy"]
    write(path, hooks)


def main():
    args = sys.argv[1:]
    cfg_path = os.path.join(os.path.dirname(os.path.abspath(__file__)), "agy-config.json")
    if len(args) >= 2 and args[0] == "--config":
        cfg_arg, args = args[1], args[2:]
        cfg_path = cfg_arg if os.path.isabs(cfg_arg) or os.path.exists(cfg_arg) else os.path.join(os.path.dirname(os.path.abspath(__file__)), os.path.basename(cfg_arg))
    if not args:
        raise RuntimeError("agy_launch.py: missing program argument")
    program, args = args[0], args[1:]
    with open(cfg_path) as f:
        cfg = json.load(f)
    if cfg.get("install"):
        real_home = os.path.expanduser("~")
        target_home = isolate_home(real_home) if cfg.get("isolated_home") else real_home
        install(cfg, target_home, real_home)
        if cfg.get("isolated_home"):
            scrub_leaked_policy_hook(real_home)
            os.environ["HOME"] = target_home
    # execvp's own error for a missing program names no file, which reads as a
    # problem with the configuration above.
    if shutil.which(program) is None:
        raise RuntimeError(program + " isn't installed in the agent image; rebuild agent-base")
    os.execvp(program, [program, *args])


if __name__ == "__main__":
    try:
        main()
    except Exception as error:
        message = "Vesper Antigravity setup: " + str(error)
        print(json.dumps({"event": "result", "result": {"status": "ERROR", "error": message}}), flush=True)
        print(message, file=sys.stderr)
        sys.exit(1)
