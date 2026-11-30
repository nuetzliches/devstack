# Guidance for AI Assistants

## Core expectations

1. **Target stack:** Rust (latest stable, edition 2024) for daemon and CLI
   ([ADR-0005](docs/adr/0005-rust-for-daemon-and-cli.md)). The dashboard is
   Vue 3 + TypeScript under `ui/`, served by the hub for every stack
   ([ADR-0006](docs/adr/0006-dashboard-vue-same-origin.md),
   [ADR-0021](docs/adr/0021-a-hub-serves-the-dashboard.md)).
2. **Language:** documentation, commits and code comments in English.
3. **Review card before the code, ADR after it**
   ([ADR-0070](docs/adr/0070-a-review-card-comes-before-the-code-an-adr-records-what-was-built.md)):
   read [`docs/adr/README.md`](docs/adr/README.md) before proposing a change
   to anything listed in its index. A change with a point in a card category
   (trust, concept, contract, term) starts with a review card of three to
   seven one-sentence points. Show it to the owner in the conversation (a
   table: category, point, what it beats, what reversing it costs), get the
   points approved there, then put the card and the approval (date, which
   points) into the description of the pull request that builds it; do not
   open an issue for a card. Do not bring the owner an ADR text to review. List what you
   decided on your own. Merge only after the owner approved the points; then
   the ADR records what was built. An ADR with status `Open` is a question,
   not a licence: do not build on either side of it.
4. **Dependencies:** MIT-compatible licences only, latest stable versions.
5. **Code style:** `cargo clippy` clean, `cargo fmt` formatted. Text a user
   sees (the dashboard, and the messages it shows) names no ADR; a reference
   goes into a code comment beside it ([ADR-0006](docs/adr/0006-dashboard-vue-same-origin.md),
   addendum 2026-11-05).
6. **Windows is a first-class target.** Every feature works on native Windows
   (process control, paths, file watching, signals) before it is called done.
   See [ADR-0011](docs/adr/0011-platform-windows-native-first.md).
   macOS is a preview ([ADR-0054](docs/adr/0054-macos-is-a-developer-platform-in-preview.md)):
   no maintainer has a Mac, so platform code gets a macOS module (or says
   "not on macOS yet") and must keep the `macos-15` CI jobs green.

## Running the stack

This repository runs itself with devstack (`devstack.toml`: the dashboard as
a Vite dev server against the mock hub, on port 5199). When devstack is
installed, start, restart and stop services through it: the devstack MCP
server (`status`, `up`, `start_service`, `restart_service`, `logs`) or the
CLI, as the skill `devstack` describes. Do not start a service by hand
(`npx vite …`, `npm run dev`, a background shell): such a process is not
devstack's, outlives the session and holds the port, so the stack's own
service then fails with "port 5199 is already in use". In a git worktree,
`devstack up` starts the worktree's lane on its own ports. Only when devstack
is not installed, start the service by hand, and stop it before you finish.

## Stack file changes

A change to the stack file format (`crates/devstack-config`) that makes an
existing file fail to load, or behave differently, is a **breaking change**.
Since 2026-11-26 the first phase of
[ADR-0023](docs/adr/0023-stack-file-compatibility.md) holds again: devstack's
users are its maintainers' small team, so a break is allowed when it gives the
lasting, technically right solution, without `version = 2` or a migration. Name
it in the review card and in the changelog (what changes for an existing file,
and what to do), and replace the frozen copy it breaks in
`crates/devstack-config/tests/compat/` on purpose. A new key gets its
`*_SINCE` constant and a warning in `validate::warnings` when `[stack]
requires` is older. The frozen files catch a break you did not intend.

## Public-repository hygiene

This repository may become public. It must not contain anything that identifies
or describes a downstream user's product, customers, hosts, service names,
internal paths, ticket numbers or credentials. Describe downstream experience
generically ("a downstream .NET + Angular stack"). Example configuration uses
invented service names (`api`, `web`, `worker`, `db`).

## Where things are

| Path | What |
|---|---|
| `docs/plan.md` | Architecture, phases, open questions |
| `docs/stack-file.md` | The stack file reference (keep in step with `crates/devstack-config`) |
| `docs/pool.md` | The pool: coordinator, nodes, lanes on other machines |
| `docs/dashboard-api.md` | The hub's and the daemon's HTTP API |
| `docs/releasing.md` | The release checklist: the release pull request, the tag, what follows |
| `skills/` | The agent skills `devstack skills install` writes (keep in step with the CLI) |
| `docs/brand/` | The mark and the wordmark: files, construction, colours |
| `docs/problem-statement.md` | The failure modes this project removes, and the requirements derived from them |
| `docs/adr/` | Decision log |
