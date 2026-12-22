---
name: ws
description: Manage ws workspaces and git worktrees from the standalone CLI. Use when the user asks to list, create, inspect, move, remove, or check workspaces, or to spin up one or more linked worktrees for tasks, issues, or branches (repo discovery, branch and base resolution, multi-item triage, .worktreeinclude audit, plan confirmation, ws add-worktree). For opening Rex sessions in workspaces, also use the ws-rex skill.
---

# ws workspaces and worktrees

Drive the standalone `ws` CLI with `--json` for structured results.
Run `ws <command> --help` for exact flags instead of guessing.
There is no Nushell dependency: `cd` and `exec` exist only in the
Nushell module, never in scripts.

## Core rules

- **Qualified targets only.** A target is always `group:name`
  (optionally nested, e.g. `group:parent/child`). Never pass bare
  names, `~` paths, absolute paths, or relative paths to `ws`;
  there is no current-directory inference. A directory outside
  every configured `[groups]` root is undiscoverable.
- **Discovery is read-only and reproducible.** `ws list` scans the
  configured group roots and their registered children; reads
  never rewrite manifests or config.
- **Mutations are explicit and previewable.** Preview with
  `ws rm --dry-run` / `ws mv --dry-run` first. `ws rm` of a
  worktree keeps its git branch; removing a workspace consumes
  unregistered directories inside it. `ws doctor` diagnoses broken
  config, manifests, and registrations.
- **Failures carry a diagnostic.** On error, surface the
  `{code, message, details}` diagnostic instead of guessing or
  retrying blindly.

Command cheat sheet (one line each; `--help` has the flags):

- `ws list [group] --kind <default|repo|worktree> --json` — discover workspaces/repos.
- `ws info <target> --json` — inspect one workspace and its children.
- `ws path <target> --json` — resolve a target to its canonical path.
- `ws create <group:name> [--git] --json` — create a plain workspace directory (parent chain must exist for nested targets).
- `ws add-worktree <branch> --repo <group:name> [--base <ref>] [--parent <group:name>] --json` — create a linked worktree sibling (or contained child with `--parent`).
- `ws mv <source> <group:name> [--dry-run] --json` — rename/move a workspace to a new qualified target.
- `ws rm <target> [--recursive] [--force] [--dry-run] --json` — remove a workspace with child/repository guardrails.
- `ws status <target> --json` — structured git status for a workspace and its children.
- `ws doctor --json` — health checks over config and workspaces.

## Worktree orchestration workflow

Never create worktrees or edit `.worktreeinclude` until Step 4 is
confirmed.

### Step 1: Resolve inputs

Accept any mix of items of work, plus overrides (`repo`, `base`,
`parent`, topology):

- **Issue keys or URLs** (e.g. `PROJ-123`, tracker URLs): if a
  tracker CLI/MCP/skill is available in this session, fetch each
  item's title, summary/description, type/labels, parent, and
  dependency links (`blocks`, `blocked by`, `relates to`). Never
  require a tracker tool; if none is available, work from what the
  user supplied or ask once for a short summary.
- **Existing branch names** (local, or `origin/<branch>`): use the
  exact name, without re-prefixing. Strip a leading `origin/` —
  `ws add-worktree` resolves same-name remote branches itself,
  and `origin/<branch>` passed as the branch would create a local
  branch literally named `origin/...`.
- **Freeform task descriptions**: derive the slug from the text.

Discover source repositories with `ws list --kind repo --json`
(fields include `group`, `name`, `path`, `kind`). Match each item
to its repository from item metadata, repo names, or explicit
instructions; if ambiguous, ask once.

Branch naming for new branches (lowercase kebab-case slug, 2–4
words so the derived directory stays readable):

- With an issue ID: `<type>/<ID>-<slug>` (default `feat`; `fix`
  for bugs, `chore`/`refactor`/`docs` when clearly indicated).
- Without an ID: `<type>/<slug>`.

Base ref: a new branch starts from the **selected checkout's local
`HEAD`** unless `--base` is given; there is **no implicit fetch**.
Check that state before omitting `--base`:
`git -C <repo-path> rev-parse --abbrev-ref HEAD`, using the `path`
from the list output. If `HEAD` is an unrelated branch or well
behind its remote, surface the exact base in Step 4 and propose
an explicit `--base` (e.g. `origin/main`, plus an approved
`git -C <repo-path> fetch origin`) instead of silently branching
from an arbitrary `HEAD`.

Never combine `--base` with an existing branch: `ws add-worktree`
rejects `--base` when the branch exists locally or on the default
remote. For a new branch with a custom `--base` (another feature
branch, `origin/release`), verify it exists first with
`git -C <repo-path> rev-parse --verify --quiet <ref>`; if missing,
offer the fetch above before creating.

Placement: by default the checkout lands as a sibling of the source
repo, named `<repo><separator><slugified-branch>` (separator from
config, default `--`; slashes in the branch become dashes). With
`--parent <group:name>` it lands inside that workspace as a
contained child named after the repo.

### Step 2: Multi-item triage (shallow)

Skip for a single item with an explicit repo. For 2+ items or
multi-repo work, triage shallowly — item metadata, stated
dependencies, at most a top-level glance at the repos. Deep
codebase research belongs in the sessions/agents that will do the
work, not here.

- **Parallel (default):** independent items → one worktree each.
- **Combined (one PR/MR):** small or tightly coupled items touching
  the same files/interfaces → one worktree mentioning all item IDs.
- **Stacked/sequenced:** item B depends on item A (stated by the
  user, a tracker blocking link, or a shared prerequisite) but
  warrants separate PRs/MRs → create A first, then B with
  `--base <branch-A>` (or defer B until A exists).
- **Multi-repo container:** one item spans several repos →
  `ws create <group>:<task-slug>` as the container, then one
  `ws add-worktree ... --parent <group>:<task-slug>` per repo.

Present the recommendation in Step 4; the user may override it.

### Step 3: `.worktreeinclude` pre-flight audit

For each unique source repository in the plan:

1. Read `<repo>/.worktreeinclude` (or the configured
   `[worktree] include_file`) from the main checkout. A missing
   file is a silent no-op for `ws add-worktree`, so absence is a
   finding, not a detail.
2. Inspect gitignored config-like files with
   `git -C <repo> status --ignored --short` (e.g. `.env*`,
   `*.local.*`, `.mise.local.toml`, `.cursor/`, local credential
   or config files).
3. Exclude build artifacts, caches, and dependency directories
   (`node_modules`, `.venv`, `venv`, `target`, `dist`, `build`,
   `__pycache__`, `.pytest_cache`, `.mypy_cache`, `.ruff_cache`,
   `.cache`, `*.log`) unless the user asks to include them. Note
   that `ws` skips symlinks escaping the checkout — warn if a
   needed local config is such a symlink.
4. Note whether the include file looks complete, what is missing,
   or that it does not exist. Do not modify it until approved in
   Step 4. (Creation fails cleanly on include collisions, but that
   does not catch files the include list simply omits — which is
   why this audit exists.)

### Step 4: Confirm the plan

Present, then wait for explicit confirmation before Step 5:

- Topology recommendation (Step 2) and brief rationale, if any.
- Workspaces table:

  ```text
  Item       | Repo (group:name) | Branch                    | Base        | Placement
  -----------|-------------------|---------------------------|-------------|----------
  PROJ-123   | work:backend      | feat/PROJ-123-short-slug  | origin/main | sibling (default)
  ```

- `.worktreeinclude` findings: proposed additions per repo, or
  "looks good / no changes needed".
- Overrides reminder: grouping, branch names, base refs,
  placement, include-file edits.

Skip the wait only if the user explicitly said to proceed without
confirmation **and** there is no ambiguity and no include-file
edit.

### Step 5: Create workspaces

Use `ws` itself, not raw `git worktree add` — `ws` owns placement,
registered children, and include copying.

1. Apply approved include-file edits (and an approved
   `git -C <repo> fetch origin` for a missing base).
2. For a multi-repo container placement, create it first:
   `ws create <group>:<task-slug> --json`.
3. For each approved workspace:

   ```sh
   ws add-worktree <branch> --repo <group>:<repo> [--base <ref>] [--parent <group>:<parent>] --json
   ```

4. Derive each qualified target from the JSON result, never from
   a guessed path: sibling worktree → `<group>:<name>`; contained
   (`--parent`) worktree → the JSON `group` is `null`, so the
   target is `<parent-target>/<name>`. Report the `path` too.
5. Do not abort remaining independent items on a single failure;
   report which succeeded and which failed, with the diagnostic.
   A failed add cleans up what it created or explicitly names what
   it retained, so read the error before retrying anything.
6. Verify when useful with `ws status <target> --json` (for a
   container, status the parent target to see its children).
