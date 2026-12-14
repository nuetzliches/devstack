# ADR-0121: Secret references in a service's env, resolved by pluggable providers

- **Status:** Accepted (card in the pull request); built
- **Date:** 2026-11-30
- **Deciders:** project owner
- **Related:** [ADR-0014](0014-native-services-take-their-configuration-from-compose.md) (a service's environment), [ADR-0027](0027-trust-between-nodes.md) (trust between nodes), [ADR-0069](0069-devstack-mcp-can-carry-the-tools-of-upstream-mcp-servers.md) (the hub's keychain), [ADR-0070](0070-a-review-card-comes-before-the-code-an-adr-records-what-was-built.md); issue #517

## Context

A stack often needs real secrets in development: an API key for an
external sandbox, a mail account, a token for a partner's test system.
They ended up in a tracked env file in plain text, in an untracked `.env`
every developer filled by hand, or behind a per-repository script that
chained the environment, `.env`, user secrets, a secret manager and a
prompt. A lane's env files travel to a pool node (ADR-0027), and an agent
working through the MCP can read them through files or logs.

## Decision

The owner approved the points in the conversation on **2026-11-30**, all
six:

| # | Category | Point | Beats | Reversing costs |
|---|---|---|---|---|
| 1 | contract | A value in `env` (a service's, a profile's) may be `{ secret = "<path>", provider? = "<name>" }`; a new key with its `*_SINCE` and a warning when `requires` is older. | A separate `[secrets]` table per service, which splits a service's environment in two places | Medium: the stack file's format |
| 2 | trust | The daemon resolves a reference only when it starts the service, and the value goes into that process's environment only: never into env files, the journal, logs, `status`, `/v1/services/{name}/env`, the MCP, telemetry or the dashboard; these show only `secret <path> (<provider>)` and whether it resolved. | Plain text in tracked env files, and agents reading values through files or the API | Low |
| 3 | concept | Providers: `keychain` (built in, the default; the OS keychain the hub uses, filled with `devstack secret set\|rm\|list <path>`, `set` reads the value from stdin, `list` shows paths only), `env` (built in, the developer's environment, for CI), `exec:<name>` (a helper `devstack-secret-<name>` on `PATH`). `[stack] secrets = "<provider>"` sets the default. | One secret manager built in | Medium |
| 4 | contract | Exec protocol: `devstack-secret-<name> get` with JSON on stdin (`{"refs": […], "project": "<origin>"}`), `{"values": {…}, "errors": {…}}` on stdout, a nonzero exit = provider not available; one call per start for all references, 10 s timeout; the helper signs in by itself. | Docker's credential-helper protocol (one secret per call, built for registry logins) | Medium: helper authors |
| 5 | trust | A missing secret or a provider that fails fails the service's start, with a message naming the reference and the provider, never a value. | A silently empty variable | Low |
| 6 | trust | A lane with secret references runs on this machine only: a move or a start on a node is refused with the reason (option a of #517). The coordinator distributes no values. Delegating to the node (option b) is a later card of its own. | Values travelling through the pool | Low: an opt-in later |

Decided by the agent alone (not asked):

- In the keychain a secret is the account `secret:<path>` under the
  service `devstack`, apart from the hub's upstream tokens
  (`upstream:<name>`). A Linux without a Secret Service keeps them in
  `secrets.json` beside the registry of stacks, readable by the user only.
- The `env` provider reads `DEVSTACK_SECRET_<PATH>`, the path in upper case
  with every character other than a letter or a digit as `_`. It reads the
  daemon's environment: the shell's at the daemon's start.
- Values are per machine and user, not per project in the keychain: the
  path is the namespace (`partner/sandbox/api-key`).
- No helper for a particular secret manager is part of this.
- A reference goes into a service's `env` and a profile's per-service
  `env`; not into a profile's `env` for every service and command (it also
  reaches commands' `exec` steps, which resolve no secrets), a command's or
  `workers.env`. This narrows point 1, which named "a profile's" `env`.
- In the model a reference is held as a marker string with NUL bytes in the
  `env` map, so a profile's layer merges over a service's as for any value,
  and any path that would hand it on as a value fails (no environment
  variable can carry a NUL) instead of passing the secret's address as if it
  were the secret.
- `devstack secret set` on a terminal reads one line (it is shown while
  typed; piping avoids that), from a pipe all of it.
- `project` for a helper is the repository's `origin`, else the stack's
  name.
- An `exec:` helper is found on `PATH` with Windows' PATHEXT (a `.cmd` shim
  of npm or Python works): the lookup the hub had for upstream servers moved
  to `devstack_proc::find_program`.

## Built

- `crates/devstack-config/src/secret.rs`: `SecretRef` and its marker,
  `env_with_secrets` (the `env` of a service and of a profile's service),
  `services_with_secrets`; `[stack] secrets`; `SECRETS_SINCE` (0.55.0) and
  its warning; validation of paths and providers.
- `crates/devstack-env`: `Origin::Secret` with an empty value; `to_dotenv`
  writes a comment instead.
- `crates/devstack-daemon/src/secrets.rs`: the providers; `launch` resolves
  the references into the process's environment only and keeps per service
  whether each resolved (`secret_states`), which `/v1/services/{name}/env`
  shows; `lanes.rs` refuses a node for a stack with references.
- `crates/devstack`: `devstack secret set|rm|list`.
- `docs/stack-file.md` ("Secrets"), `docs/dashboard-api.md`, both skills.

After the code and security reviews before 0.55.0, still within the
approved points:

- The node refusal reads the stack file the lane runs with (its worktree's
  own), in `not_in_pool`, which every start, move and restart on a node
  passes; before it read the main tree's.
- The daemon takes `DEVSTACK_SECRET_*` out of its own environment when it
  starts (`secrets::take_env_secrets`): no child inherits them, and
  `${DEVSTACK_SECRET_…}` in the stack file is an error, since it would turn
  a secret into a plain variable that `devstack env` shows.
- An `exec:` helper runs as a tree of its own (`devstack_proc::Call`), its
  output read only within the 10 s; its words in a failure are one line, cut
  short; the origin it is told has no credentials.
- Linux: whether there is a keychain is probed once per process with a
  probe account of its own; the file fallback is in devstack's profile
  directory and refused without one. `devstack secret set` reads without
  echo (`rpassword`, Apache-2.0) and says where the value went; Windows
  refuses a secret over 1280 characters.
- `devstack env --export dotenv` writes a secret as a comment.

## Consequences

- Since [ADR-0131](0131-a-keychain-secret-is-bound-to-the-projects-that-may-use-it.md)
  (#653), a keychain secret is bound to the projects that may use it; the
  point above that values are per machine and user, with the path as the
  only namespace, holds for `env` and `exec:` only.
- A secret is set once per machine and never lands in the repository, in a
  lane's files or in what an agent can read.
- A stack with secret references cannot run its lanes on a pool node until
  the delegation card (option b) is built.
- A helper for a secret manager (Vault, 1Password, `pass`, ciphr) is a
  small program of its own, outside devstack.
