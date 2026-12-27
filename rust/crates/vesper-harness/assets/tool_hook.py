"""Run-scoped policy bridge shared by Claude Code and Codex. Fail closed."""
import json
import os
import sys
import urllib.request

def policy_timeout():
    # A host turn's policy call may be held open while the person decides:
    # wait that long plus 5 s, so Vesper's own timeout answer arrives first.
    try:
        wait = int(os.environ.get("VESPER_POLICY_TIMEOUT_SECS", "").strip())
    except ValueError:
        wait = 0
    return wait + 5 if wait > 0 else 15

def main():
    try:
        event = {"tool_name": "mcp__vesper__whoami", "tool_input": {}} if sys.argv[1:] == ["--check"] else json.load(sys.stdin)
        headers = {"Content-Type": "application/json", "Authorization": "Bearer " + os.environ["VESPER_POLICY_TOKEN"]}
        job_id = os.environ.get("VESPER_SUBAGENT_JOB_ID", "")
        if job_id:
            headers["X-Vesper-Subagent-Job"] = job_id
        payload = {"tool": event["tool_name"], "input": event.get("tool_input", {})}
        project_dir = os.environ.get("VESPER_PROJECT_DIR", "").strip()
        if project_dir:
            payload["project_dir"] = project_dir
        request = urllib.request.Request(
            os.environ["VESPER_POLICY_URL"],
            data=json.dumps(payload).encode(),
            headers=headers,
            method="POST",
        )
        # Credentials must never follow a redirect to another origin.
        class NoRedirect(urllib.request.HTTPRedirectHandler):
            def redirect_request(self, req, fp, code, msg, headers, newurl):
                return None
        with urllib.request.build_opener(NoRedirect).open(request, timeout=policy_timeout()) as response:
            decision = json.load(response)
        if decision.get("decision") == "allow":
            print("{}")
            return
        reason = decision.get("reason", "Vesper denied the tool")
    except Exception:
        reason = "Vesper tool policy is unavailable. Do not run this tool; end the turn and ask for help."
    print(json.dumps({"hookSpecificOutput": {"hookEventName": "PreToolUse", "permissionDecision": "deny", "permissionDecisionReason": reason}}))

if __name__ == "__main__":
    main()
