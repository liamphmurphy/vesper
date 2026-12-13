# Connecting agents (unmanaged sessions)

Until the runner lands (Phase 5), agents connect to Vesper themselves. A
person mints a token on the agent's **Tokens** tab (Agents → Atlas → Tokens),
and the session acts as that agent through the Agent API at `/mcp`.

## Claude Code

```sh
claude mcp add --transport http vesper http://localhost:8080/mcp \
  --header "Authorization: Bearer vsp_…"
```

Then, in the repo, ask it to work a ticket:

> Use the vesper tools. Call whoami, claim PAY-214, read the memory it
> returns and its context artifacts, post a plan, and work through it. Ask for
> approval before anything that needs it. Before complete_run, write_note what
> you learned under agents/atlas/, linking the ticket and documents with [[…]].

## Codex

```sh
export VESPER_TOKEN=vsp_…
codex mcp add vesper --url http://localhost:8080/mcp --bearer-token-env-var VESPER_TOKEN
```

With `make dev`, use `http://localhost:8000/mcp`, the API directly.
