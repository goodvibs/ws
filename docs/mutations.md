# Filesystem and Git mutations

Callers pass the original selection to core. Neither frontend nor
Rex independently reconstructs a deletion footprint.

## Manifest and containment

Use `.ws.toml` in the parent directory. No manifest = no children.
Supported schema — every entry is a relative path strictly inside
the parent:

```toml
[[children]]
path = "backend"

[[children]]
path = "tools/cli"
```

Rules for `path` and legacy manifests:

- `path` must be a relative path of direct-name segments (nested
  paths like `tools/cli` are fine): no absolute paths, `~`, `.`/`..`
  components, empty segments, or backslashes.
- Legacy manifests may carry an absolute `path` and/or an
  `owned = ...` key: the `owned` key is ignored on parse (and
  preserved as an unknown field on edits), but an absolute or
  escaping `path` makes the whole manifest invalid.
- There is no external or "non-owned" child — a directory outside
  the parent is not its child; move it under a group root instead.
- Treat unreadable, invalid UTF-8/TOML, symlink, nonregular file or
  malformed known fields as **invalid**, not absent. `doctor`
  identifies the file and cause; inspection can expose the workspace
  but must not present an invalid manifest as a verified empty child
  list. Use `invalid_manifest` for `info` when its own child list
  cannot be read.
- For list/selection, enumerate entries independently of reading
  manifests; an invalid manifest must not make a directory invisible
  to removal checks. Never rewrite a manifest while reading it.
- Fix an invalid legacy manifest by hand: rewrite the entry as a
  relative path inside the parent, or remove it if the directory is
  genuinely external.

Containment and registration:

- Every child is contained: it must be strictly inside its parent,
  both as selected and physically resolved.
  - Validate each original path component before normalizing away
    `..`; an intermediate symlink cannot grant authority.
  - A final symlink may be a child only when the link and its
    resolved directory are contained; the action is still
    **unlink**, not follow.
  - A validated missing contained path is representable if its
    existing ancestors are safe.
  - `parent-tools` is not inside `parent`.
  - Self-registration, ambiguous matches and cycles in a containment
    walk are errors.
- All entries are stored as relative paths inside the parent.
  - Re-registering the same child updates its registration without
    duplicating it or rewriting its original path/extension fields.
  - Registration happens only through creation or
    containment-changing operations — nested `create`, `mv` into a
    workspace, `add-worktree --parent` — never by adopting an
    existing directory.
  - Detach happens only as part of `rm`/`mv`: the registering
    ancestor is found by walking up from the workspace to its group
    root (the same lookup for both), and the match is by canonical
    identity against the ancestor manifests' relative entries.
- Edits preserve everything else:
  - Read exact original bytes, edit only the chosen registration
    with a TOML-preserving editor, compare the snapshot at
    publication, use a same-directory temporary file and atomic
    rename, preserving file mode. Serialize cooperating `ws`
    writers.
  - Removing the last child removes the `children` key; remove the
    file only if no unrelated content would be lost.
  - Preserve unknown top-level and per-child data, TOML dates/times,
    comments and literal strings. Never mutate through symlinks.
  - An invalid manifest grants no deletion authority: commands that
    need the child list fail with `invalid_manifest` until the file
    is corrected, and `doctor` names the offending manifest.

## Worktree setup is one operation

1. **Resolve placement and branch source.**
   - Validate branch via Git, reject option-like branch/base and
     blank values.
   - Resolve the repo from the required `--repo` qualified target
     (`group:name`, optionally nested) to a real Git checkout and
     find the main checkout/common dir.
   - Placement is derived from names only — there is no explicit
     destination: by default a sibling
     `<repo-basename><separator><branch-slug>`, or with
     `--parent <target>` a contained child `<parent>/<repo-basename>`
     (an error if that path is taken).
   - Slug replaces runs outside `[A-Za-z0-9._-]` with `-`, collapses
     repeated hyphens, trims edge hyphens; reject an empty result.
2. **Select the branch base.**
   - Select `origin` if present, otherwise the only remote,
     otherwise no default remote.
   - Reuse an existing local branch; otherwise create from an
     existing selected remote branch of the same name; otherwise
     from explicit `--base`, or from the selected checkout's HEAD
     (resolved in that checkout, so `--repo` pointing at a linked
     worktree on `release` starts a new branch at `release`, not at
     the main checkout's HEAD or remote HEAD).
   - Refuse `--base` if the branch already exists locally/on that
     remote. Resolve and remember the commit for new branch
     creation.
   - Do not fetch, switch the main checkout, overwrite symbolic
     refs, or steal a checked-out branch.
3. **Create the worktree, register contained children last.**
   - Reject an existing destination (even empty/dangling), an
     existing Git worktree registration or a destination inside Git
     metadata.
   - Reserve missing directories via exclusive mkdir; record their
     identities.
   - If creating a branch, remember which ref/OID and tracking
     config this run created.
   - Register/checkout with Git, verify identity, copy includes,
     construct return value, and publish the contained child
     registration **last**. Normal success returns the workspace
     and leaves the branch checked out in the new worktree.
4. **On failure, clean up only this run's own effects.**
   - Remove only this run's unchanged worktree and registration,
     compare-and-delete only this run's unused new ref at the
     recorded OID, undo only unchanged tracking keys changed by
     this run, and remove exclusively created, still-identical
     empty ancestor directories in reverse order.
   - A preexisting branch or changed resource survives.
   - If ownership of the partial result is uncertain, report
     original error, retained paths/branch and what to inspect; do
     not broaden cleanup to force a clean outcome.

`.worktreeinclude` handling:

- Read from the main checkout. Missing list is a no-op; trim lines,
  ignore blanks/comments, expand relative globs component by
  component including `**` and hidden entries. Copy overlapping
  selections once.
- Never descend through symlinks on either side, into Git metadata,
  or into the destination from the source walk.
- Copy a safe relative leaf link **as a link** only if it stays
  internal in both checkouts (including dangling-internal links);
  skip unsafe selections with a warning.
- A real type collision, unsupported entry or copy failure fails
  the add.
- Preserve mode/timestamps, apply directory attributes after
  copying children, and replace a regular destination file without
  modifying an inode shared via a hard link. Do not delegate to an
  unchecked recursive copy.

## Removal: a snapshot for this call only

`plan(request, context) -> Plan`, `preflight(&Plan)`, and
`execute(Plan) -> RemovalResult | WsError` are conceptual
signatures, not three public mutation commands. `Plan` contains
original selection, action dependencies, containment authorizers,
path/manifest/Git observations and expected absences. `Effect` in
the public API is an outcome or preview row, **not** execution
authority. No journal/table of completed actions; any writer lock
must release on process death without manual recovery. One advisory
writer lock per user/state location is a sufficient starting point
for cooperating commands; preview/reads do not create or acquire
writable state. A lock doesn't replace revalidation against
non-`ws` changes.

1. **Select the operation.**
   - `rm` requires a qualified target (`group:name`, optionally
     with a nested suffix); there are no bare-name, relative, or
     absolute spellings.
   - A final symlink, even dangling, is unlink-only and never
     grants authority over the target.
   - When the deleted workspace is registered in an ancestor
     manifest, the registration is detached as the plan's final
     step — it appears in previews like any other effect, and the
     detach's snapshot/identity checks run at execution. There is
     no standalone detach command.
   - An already missing target that is still registered detaches
     its registration with `removed:false` and a lone
     `detach_child` effect (absence is not evidence this invocation
     deleted it); an unregistered missing target returns
     `not_found`.
2. **Bound the graph.**
   - Start at the selected entry. Account for direct configured
     group entries and child edges (including recursively
     registered children); retain entry and resolved paths, aliases
     and missing edges. Do not walk arbitrary subtrees to discover
     `.git` or `.ws.toml`.
   - Without `--recursive`, a workspace with **any** registered
     children is refused (including missing children). With it,
     follow validated contained edges.
   - A present known nested workspace cannot be swept up by a
     physical action without authorization: a known group entry
     inside the footprint blocks removal until it is removed first.
   - Scan entries are known roots, not ownership edges into a
     parent. Explicitly naming a workspace authorizes its root;
     contained descendants are included only via the recursive edge
     walk.
   - An unregistered, undiscovered nested clone is ordinary
     content: no preview row or separate dirty/force check.
     Physically deleting a directory still removes its ordinary
     contents; the preview says so via `consumes_contents`.
3. **Preflight everything before mutating.**
   - Check component-aware containment, no symlink ancestors of a
     destructive entry, directory type and identity, `/`, home and
     configured group roots (including deleting an ancestor that
     contains one), valid manifests/containment and a writable
     parent.
   - Removal does not depend on the current directory — there is no
     guard against deleting the workspace the caller stands in.
   - Unlinking an alias does not erase the target. Fail with the
     blocking path, not "unsafe" alone.
   - Use `symlink_metadata`/no-follow walks, directory-relative
     operations and live directory handles for destructive
     traversal. Do not use a raw string prefix or inode alone.
   - If a necessary identity/permission check fails, it is not
     evidence of absence.
4. **Verify Git before authorizing disk removal.**
   - Use machine-readable NUL-framed worktree registration/status,
     exact checkout/common/admin paths, backlink and
     lock/prunable status. Distinguish a registered linked checkout
     from a `.git` pointer for a submodule/separate gitdir or copied
     metadata. Refuse unknown or inconsistent Git metadata.
   - Main/bare repo removal requires `--force` and no registered
     linked checkout outside the plan. Dirty linked worktree needs
     `--force`.
   - Without force, preflight indexed files under planned children
     and dirty state **before** child actions: a child action must
     not manufacture tracked deletions in the containing checkout.
   - Ignore only untracked paths consumed by verified contained
     actions and a disposable ws-only manifest, never arbitrary
     user edits.
   - Git does final worktree removal; keep the branch. Do not
     silently force Git to bypass its final check. `--force` never
     bypasses membership, locks, path protection or containment.
5. **Order actions.**
   - All contained child entries before consuming parents; all
     linked checkouts before their main repo; detach from a
     surviving parent after confirmed physical removal.
   - When the parent itself will disappear, don't rewrite its
     manifest purely to detach its registrations; report them as
     detached only after parent removal.
   - Detect unsatisfiable cycles before effects; use stable path
     order for independent actions.
   - Read-only preview runs through the same checks, gives ordered
     intended effects, and changes no file, Git index, lock, or
     terminal.
   - Use Git read commands without optional locks.
6. **Execute and report.**
   - Replan under the writer lock for a real invocation; do not
     accept a serialized preview as a plan.
   - Revalidate affected entries, ancestors, manifest
     snapshot/owner, protected paths, and Git
     registrations/cleanliness immediately before acting.
   - Stop on observed replacement, newly appeared missing child,
     changed registration, or already-consumed path reappearing
     **during this call**.
   - Use fd-relative, non-following operations where the OS
     supports them; recheck after an external Git call. This is not
     a transaction with arbitrary external processes.
   - Record confirmed effects in memory only. If a recursive
     filesystem/Git action fails after changing part of its
     contents, report the action as uncertain, not as "nothing
     changed" or as a confirmed physical root.
   - Return `partial` on a known or possible partial effect; never
     close terminals for uncertain effects.
7. **Retry from current state.**
   - The next explicit command starts over.
   - Missing contained descendants under a surviving parent are
     skipped; a still-registered, missing child is detached by
     re-running `rm` on it (`removed:false`).
   - If a replacement is present, apply the same fresh containment,
     path and Git checks as for a first invocation: it **may be
     deleted**.
   - A new repo still requires `--force`.
   - A wholly missing root gives `not_found` even if an earlier run
     may have succeeded.
   - If Git left inconsistent administrative metadata, report it
     rather than treating a re-run as permission to prune unrelated
     registrations.

### Behavioral invariants (assert disk and Git state)

- Plain parent with registered contained children: `rm parent`
  without `--recursive` is refused and neither child is touched;
  with `--recursive` the preview shows children before parent and
  writes nothing.
- Failure after a confirmed child removal: the error names
  confirmed, unapplied, and uncertain actions separately; the
  parent remains; fixing the cause and rerunning skips the absent
  child and removes the rest. No recovery files.
- A replacement recreated at a still-registered contained path
  **before** a retry is treated by fresh checks like any first
  invocation; a replacement that fails them (e.g. a repo without
  `--force`) blocks the whole run before anything is deleted.
- A path replaced **between preflight and its action in one
  invocation** stops the run on identity mismatch; the replacement
  and parent survive and confirmed earlier actions are reported.
- A wholly missing root is `not_found`, never a fabricated success.
- `rm` of a registered child failing at the manifest write after
  physical deletion: retrying `rm` on the now-missing target
  detaches with `removed:false` and only a `detach_child` effect.
- `rm g:alias` where the alias points at an external checkout
  unlinks only the alias.
- An unregistered nested clone is ordinary content consumed with
  its parent; the same directory as a known scan entry inside the
  footprint blocks removal; as a contained repo it requires
  recursion and `--force`; directly named, ordinary repo rules
  apply.
- A clean main repo with a linked worktree outside the plan, or a
  locked linked worktree inside it, refuses even with `--force`,
  before any deletion. Both checkouts in the plan: linked first,
  main last.
- Root/home/group (or a containing directory), a symlink ancestor,
  a changed manifest, and a dirty worktree each refuse with the
  specific blocking path and a surviving sentinel — dangerous cases
  also under `--force`.
- Worktree-add failures (include collision, parent write failure,
  preexisting/advanced branch, destination replacement) never erase
  an existing or changed branch or directory; resources this run
  owns are cleaned up or explicitly named as retained.

## Move: rename to a new qualified target

`mv(source, dest)` renames a workspace directory to a new exact
qualified target. Both spellings are `group:name` with an optional
nested suffix — the destination may name a group root entry
(`personal:task`) or a contained path inside a workspace
(`personal:task/api`). There is no path, bare-name, or cwd-relative
form, and `mv` never edits `config.toml`: destinations exist only
inside configured group roots. A nested destination's parent chain
must already exist (groups are roots, not created on demand); a
taken destination — including a dangling symlink at the final path
— is `already_exists`.

1. **Preflight everything before mutating.**
   - Resolve the source strictly: it must exist as a real
     directory; a final symlink is refused (name the real workspace
     directly) and a missing source is `not_found`.
   - Check the destination parent chain exists as directories, the
     destination is absent, and neither path contains the other (no
     moving a workspace into itself or onto an ancestor of itself).
   - Protected roots apply as for removal: `/`, home, and configured
     group roots cannot be the moved entry.
   - The move is rename-only: source parent and destination parent
     must be on the same filesystem (`st_dev` compared in
     preflight; cross-device is refused, never copy+delete).
2. **Bound the Git inventory like removal.**
   - Walk the registered graph from the source — recursively
     registered contained children (re-validated for containment;
     symlink children are not entered) plus known scan entries
     physically inside the footprint.
   - A known entry spelled outside the moved tree that resolves
     inside it (an alias in another group) blocks the move, since
     the rename would dangle it.
   - Do not walk arbitrary subtrees: an unregistered nested clone
     is ordinary content that rides along with the rename including
     any stale `.git` pointers it carries — the same posture as
     removal's ordinary content.
   - Classify each inventoried checkout with machine-readable Git
     inspection; for every affected main, enumerate its registered
     linked worktrees.
   - Any locked or prunable registration in the affected set
     refuses the whole move before anything mutates.
3. **Plan the repair pass, don't move worktrees first.**
   - Linked worktrees inside the subtree cannot be
     `git worktree move`d to destinations whose parent chain does
     not exist yet.
   - Instead the plan records, per affected main, the post-move
     paths of every linked worktree that moves (and of the main
     itself when it moves).
   - After the rename, `git worktree repair -- <paths...>` runs
     from each post-move main with explicit new paths, rewriting
     both each worktree's `.git` file and the matching `gitdir`
     backlink.
   - This covers all four shapes uniformly: linked-inside/
     main-outside, main-inside/linked-outside, both-inside, and no
     Git at all.
4. **Registration follows containment.**
   - The moved root's own manifest is never rewritten — its child
     paths are relative and stay valid at any depth, including
     registrations whose directories are missing (missing children
     do not block a move; `doctor` still reports them).
   - If the source is registered in a parent manifest (found by
     walking ancestors to the containing group root — the same
     lookup `rm` uses for auto-detach), the move detaches it; a
     same-parent rename then re-registers under the new name.
   - A nested destination registers the moved workspace in the
     destination parent's manifest.
   - A destination that is a direct group-root entry gets no
     registration — scan discovery finds it. Nested qualified
     targets resolve unregistered paths; moving into a workspace is
     what registers it there.
5. **Execute under the writer lock, replan first.**
   - As with removal, the plan is rebuilt under the lock from
     current state before acting.
   - Order: `fs::rename`, then the Git repair pass, then manifest
     detach/register snapshot-checked edits.
   - The rename is the point of no return and there is no rollback
     across filesystem, Git, and manifests: a failure after it
     returns `partial` naming the completed steps and the recovery
     (the exact `git worktree repair` command, or a manual
     `.ws.toml` edit / moving the directory back).
   - `--dry-run` projects the rename, repairs, and manifest edits
     and mutates nothing.
