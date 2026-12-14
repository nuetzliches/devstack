# ADR-0131: A keychain secret is bound to the projects that may use it

- **Status:** Accepted (card in the pull request); built
- **Date:** 2026-12-14
- **Deciders:** project owner
- **Related:** [ADR-0121](0121-secret-references-in-a-services-env.md) (secret references), [ADR-0023](0023-stack-file-compatibility.md) (breaking changes), [ADR-0070](0070-a-review-card-comes-before-the-code-an-adr-records-what-was-built.md); issue #653

## Context

ADR-0121 keeps a secret per machine and user, with its path as the only
namespace. A stack file can name any path, and `devstack up` sets the value
in a process the stack file defines, so a cloned repository, or an agent
that writes a worktree's stack file, can read a secret meant for another
project. `devstack up` on an untrusted repository runs its code anyway, and
on Windows and Linux any process of the user can read the keychain, so this
is hardening; on macOS an item devstack created is released through
devstack without a prompt, so there it matters most.

## Decision

The owner approved the points in the conversation on **2026-12-14**, all
six:

| # | Category | Point | Beats | Reversing costs |
|---|---|---|---|---|
| 1 | concept | A project is the repository's `origin`, compared as host/owner/name (scheme, user, `.git` and case ignored), and without an `origin` the path of the main working tree; every worktree and lane of a repository is the same project. | The stack's id or the stack file's hash, which differ per worktree and change with every edit; the stack's name, which the stack file itself sets | Medium |
| 2 | contract | `devstack secret set <path>` binds the secret to the project of the current directory; `--for <origin\|path>` (repeatable) adds others, `--any` lets every project use it; outside a repository one of them is required. | Asking once in the CLI or the dashboard when a stack file first uses a path: that needs a pending state in the start path and a dialog, and a file hash asks again after every edit | Medium: the CLI |
| 3 | trust | A binding changes only together with the value (`set` again); there is no `allow` command, because an agent with a shell could run it without knowing the value. | A separate `devstack secret allow <path>` that binds an existing secret to one more project | Low |
| 4 | trust | The binding lives in the same keychain item as the value, never in a file beside it; the daemon refuses a reference whose project the secret is not bound to, and its message names the path and this project but not the projects it is bound to. | A bindings file in the profile directory, which any process of the user can edit without the value | Low |
| 5 | contract | Breaking: a secret set before this has no binding and is refused until it is set again; `devstack secret list` shows "set, not bound: set it again", and the changelog says so. | Treating old secrets as `--any`, which leaves the hole open for every secret that already exists | Low (the users are the team) |
| 6 | concept | Only the `keychain` provider is bound; `env` (the shell, CI) and `exec:` helpers stay as they are, since a helper already receives `project` and binding is its job. | A binding check in front of every provider | Low |

Decided by the agent alone (not asked):

- A keychain item is `devstack-secret/1` and a newline, then JSON
  `{"for": [...], "value": "..."}` or `{"any": true, "value": "..."}`. An
  item without the mark was set before and is bound to none.
- Windows' limit of 1280 characters counts the whole item, the projects
  included.
- The main working tree is found with `git rev-parse --git-common-dir`, so
  a lane's worktree of a repository without `origin` is its main tree's
  project; a directory outside git is its own path.
- `--for` takes a directory (the project of its repository) or an origin;
  `host/owner/name` as typed counts as an origin. A local path as `origin`
  (`C:\repos\x`, `file://`) is no origin: such a repository is its main
  tree's path.
- A port in an origin is ignored, so the HTTPS and the SSH URL with a port
  are one project.
- `GET /v1/services/{name}/env` reports `refused (keychain)`; before, every
  reference of a start that failed reported `missing`, now each reports
  its own outcome.
- Found while verifying on Windows and fixed in the same change:
  `devstack secret set` kept the byte order mark that Windows PowerShell 5.1
  puts in front of what it pipes to a program, as the first character of
  the secret.

## Built

- `crates/devstack-daemon/src/secrets.rs`: `Project`, `project_of`,
  `project_arg`, `origin_key`, `in_repository`; `Scope` and the item
  encoding; `keychain_set` takes the scope, `keychain_access` replaces
  `keychain_has`; `resolve` returns `Resolved` with each failure and
  whether it was a refusal.
- `crates/devstack-daemon/src/supervisor/lifecycle.rs`: a start resolves
  for `project_of(repo)`, and keeps `refused (keychain)` per variable.
- `crates/devstack`: `devstack secret set <path> [--for <origin|dir>]...
  [--any]`; `devstack secret list` shows whether a secret is for this
  project, for other projects, or not bound.
- `docs/stack-file.md`, `docs/dashboard-api.md`, the skill `devstack`,
  `CHANGELOG.md`.

## Consequences

- A stack file of another repository no longer gets a keychain secret it
  names, unless the secret was set for it or for every project.
- Every keychain secret set before has to be set once more, in its
  repository.
- An agent cannot widen a binding without the value; it can still change a
  repository's `origin` or read the keychain directly on Windows and
  Linux, which this does not prevent.

*Amended 2026-12-14 (review before 0.60.0):*

- The binding is to the repository, not to a stack file: every stack file
  in its tree gets its secrets, also one in a subfolder without a `.git` of
  its own (an example, a vendored project). Point 1 meant that; a folder
  that must not get them is a repository of its own.
- `--for` takes an origin without a scheme only with a host that looks like
  one (a dot in it, or `localhost`): `owner/name` alone bound to a project
  no repository is, and is now refused with "did you mean
  `github.com/owner/name`?". The SSH form `alias:owner/name` stays allowed.
- A start asks git for the project only when a reference uses the keychain
  (the key) or an `exec:` helper (its project), and once per supervisor:
  before, every start with any reference ran two more git calls.
