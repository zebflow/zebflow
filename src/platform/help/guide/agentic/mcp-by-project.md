# MCP by Project

MCP access in Zebflow is project-scoped: one server per project, at
`POST /api/projects/{owner}/{project}/mcp`, streamable HTTP with
`Authorization: Bearer <token>` and `Accept: application/json, text/event-stream`
(the request is refused with 406 without that header).

The token is an **MCP key**: one per person's agent, made in the Studio (the
MCP button in the project shell) or with `POST /api/projects/{owner}/{project}/mcp/keys`.
A key acts as one person and carries only rights that person holds; its
secret (`zfk_…`) is shown once. `GET …/mcp/keys` lists the keys without
secrets, `DELETE …/mcp/keys/{key_id}` revokes one.

That server is the project's **dev** MCP: the fixed tool set an agent uses to
build the project (`pipeline_register`, `pipeline_execute`, `file_read`,
`help`, and the rest — see `help("platform/agent")`). It answers on the
platform address only, never on a project host.

An **app** publishes its own functions separately: every active
`trigger.mcp` with the same `--route` is one tool of a published MCP server on
the `mcp` surface — `/_mcp/ROUTE` on the project's hosts and
`/mcp/{owner}/{project}/ROUTE` on the platform, off by default (Settings →
Addressing), behind the `--auth` each route declares. A published tool is
never listed or callable on the dev MCP, and a published server lists nothing
but its own tools. It admits only the app's own credential — an API key or a
token the app signed — never a Zebflow login, Studio session or dev MCP key.
For the ChatGPT and claude.ai connectors, which sign in with OAuth, a route
declares `--auth oauth --credential <jwt key> --login /auth/login`: the route
is its own OAuth server, people sign in on the app's login page (which ends in
`auth.oauth.approve`), and the connector receives the app's tokens —
`help("pipeline/examples/mcp-oauth-login")`. Their claims reach each run as
`input.mcp.auth`, with `client_id` and `client_name` naming the connection.

What a client reads besides `--name` and `--description`: `--tool-title` (a
display name), `--read-only` or `--destructive` (clients run the first freely
and ask before the second; never both), and `--instructions` — the server's
short word to a connecting client, carried by at most one tool of a route.

That matters because agents should operate with clear boundaries:

- one owner
- one project
- one capability envelope

## Why this is important

It makes agent access:

- easier to reason about
- easier to revoke
- easier to audit
- cheaper to operate safely

For the deep operational reference, see `help("platform/agent")`.
