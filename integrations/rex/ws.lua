-- Rex integration for `ws` (workspace & worktree sessions).
--
-- Usage in ~/.config/rex/init.lua:
--   require("ws_rex").setup({ ws_bin = "/path/to/ws" })
--
-- Install by symlinking this file as `ws_rex.lua` beside init.lua
-- (see `./install.sh --rex` or docs/rex.md). The `ws` binary is
-- resolved via setup({ ws_bin = ... }), then $WS_BIN, then bare `ws`
-- on PATH — set an absolute ws_bin when Rex is launched from a GUI,
-- where PATH may not contain the `ws` install directory.
--
-- `ws` owns on-disk workspace discovery, creation, worktree lifecycle, and
-- removal guardrails. This plugin owns terminal lifecycle and layout.
-- It is stateless: every open creates a new session (duplicates are
-- allowed); nothing is persisted plugin-side.

local M = {}

-- `ws` argv prefixes and flag spellings for the commands this plugin
-- calls. Hand-maintained: keep in sync with the CLI surface (the
-- smoke test exercises these against a real `ws` binary).
local WS_COMMANDS = {
  list = { "list" },
  path = { "path" },
  complete = { "complete" },
  create = { "create" },
  worktree_add = { "worktree", "add" },
  mv = { "mv" },
}

local WS_FLAGS = {
  list = { kind = "--kind" },
  path = {},
  create = { git = "--git" },
  worktree_add = { repo = "--repo", base = "--base", parent = "--parent" },
}

local function argv_for(key)
  local argv = {}
  for _, a in ipairs(WS_COMMANDS[key]) do
    table.insert(argv, a)
  end
  return argv
end

local function home_dir()
  return os.getenv("HOME") or ""
end

local function trim(s)
  if type(s) ~= "string" then
    return ""
  end
  return (s:gsub("^%s+", ""):gsub("%s+$", ""))
end

local function expand_path(dir)
  local home = home_dir()
  if home ~= "" then
    if dir == "~" then
      return home
    elseif dir:sub(1, 2) == "~/" then
      return home .. dir:sub(2)
    end
  end
  return dir
end

local function tilde_path(path)
  local home = home_dir()
  if home ~= "" and path:sub(1, #home) == home then
    return "~" .. path:sub(#home + 1)
  end
  return path
end

local function basename(path)
  local cleaned = path:gsub("/+$", "")
  if cleaned == "" then
    return "/"
  end
  return cleaned:match("([^/]+)$") or cleaned
end

local function dirname(path)
  if type(path) ~= "string" then
    return nil
  end
  return path:match("^(.*)/[^/]+$")
end

local function shell_quote(s)
  if s:match("^[%w%-%._/:%+=,@]+$") then
    return s
  end
  return "'" .. s:gsub("'", "'\\''") .. "'"
end

local function ws_bin(opts)
  local explicit = trim(opts and opts.ws_bin)
  if explicit == "" then
    explicit = trim(os.getenv("WS_BIN"))
  end
  if explicit ~= "" then
    return expand_path(explicit)
  end
  return "ws"
end

local function exec_env(opts)
  local home = home_dir()
  local seen = {}
  local parts = {}
  local function add_dir(d)
    if type(d) == "string" and d ~= "" and not seen[d] then
      seen[d] = true
      table.insert(parts, d)
    end
  end

  local wb = ws_bin(opts)
  if wb:sub(1, 1) == "/" then
    add_dir(dirname(wb))
  end

  local base_path = os.getenv("PATH") or "/usr/bin:/bin"
  for dir in base_path:gmatch("[^:]+") do
    add_dir(dir)
  end

  return {
    HOME = home,
    PATH = table.concat(parts, ":"),
    XDG_STATE_HOME = os.getenv("XDG_STATE_HOME"),
    XDG_CONFIG_HOME = os.getenv("XDG_CONFIG_HOME"),
    WS_CONFIG = os.getenv("WS_CONFIG"),
  }
end

-- ws client: one section owns exec/decode/diagnostics. `client_exec`
-- never raises for a ws failure; it returns a structured result:
--   { ok = true,  stdout = ... }
--   { ok = false, message = ..., diag = { code, message, details } | nil,
--     transport = ..., code = <exit code> | nil }
-- `diag` is the decoded `--json` error object when stderr carried one.
-- `exec` remains as the raising entry point for callers that want stdout.

local function decode_diag(text)
  local decoded, dec_err = rex.json.decode(tostring(text))
  if dec_err == nil and type(decoded) == "table" and decoded.code ~= nil then
    return decoded
  end
  return nil
end

local function client_exec(cmd, stdin, opts)
  local res, err = rex.exec(cmd, { env = exec_env(opts), stdin = stdin })
  if err ~= nil then
    return {
      ok = false,
      message = "Could not run " .. cmd[1] .. ": " .. tostring(err),
      transport = tostring(err),
    }
  end
  if res == nil or not res.ok then
    local msg = trim(res and res.stderr or "")
    return {
      ok = false,
      message = msg ~= "" and msg or (cmd[1] .. " exited with code " .. tostring(res and res.code)),
      diag = msg ~= "" and decode_diag(msg) or nil,
      code = res and res.code,
    }
  end
  return { ok = true, stdout = res.stdout or "" }
end

local function raise_for(result)
  if result.ok then
    return result.stdout
  end
  error(result.diag and result.diag.message or result.message, 0)
end

local function exec(cmd, stdin, opts)
  return raise_for(client_exec(cmd, stdin, opts))
end

local function exec_json(cmd, stdin, opts)
  local out = trim(exec(cmd, stdin, opts))
  if out == "" then
    return nil
  end
  local decoded, dec_err = rex.json.decode(out)
  if dec_err ~= nil then
    error("Invalid JSON from " .. cmd[1] .. ": " .. tostring(dec_err), 0)
  end
  return decoded
end

-- The qualified `group:name` spelling of a listed
-- workspace row: the only target syntax the `ws` CLI accepts.
local function qualified_target(entry)
  if entry.group ~= nil and trim(entry.group) ~= "" and entry.name ~= nil and trim(entry.name) ~= "" then
    return entry.group .. ":" .. entry.name
  end
  return entry.path or entry.name or ""
end

local function workspace_path(target, opts)
  if trim(target) == "" then
    error("Workspace path is required", 0)
  end
  local path_cmd = { ws_bin(opts) }
  for _, a in ipairs(argv_for("path")) do
    table.insert(path_cmd, a)
  end
  table.insert(path_cmd, target)
  local out = exec(path_cmd, nil, opts)
  return (out:gsub("\n$", ""))
end

-- Configured group names straight from the binary, independent of
-- whether any group already has entries (unlike deriving them from
-- `list`), so creating the first workspace in a group works.
local function configured_groups(opts)
  local cmd = { ws_bin(opts) }
  for _, a in ipairs(argv_for("complete")) do
    table.insert(cmd, a)
  end
  table.insert(cmd, "groups")
  local groups = {}
  for name in exec(cmd, nil, opts):gmatch("[^\r\n]+") do
    local cleaned = trim(name)
    if cleaned ~= "" then
      table.insert(groups, cleaned)
    end
  end
  return groups
end

local function run_ws_json(argv, opts)
  local cmd = { ws_bin(opts) }
  for _, arg in ipairs(argv) do
    table.insert(cmd, arg)
  end
  table.insert(cmd, "--json")
  return exec_json(cmd, nil, opts)
end

-- Layout helpers & launch argument validation ---------------------------------

function M.terminal_block(cwd, command, extra_opts)
  local options = { cwd = cwd }
  if command ~= nil then
    options.command = command
  end
  if type(extra_opts) == "table" then
    for k, v in pairs(extra_opts) do
      options[k] = v
    end
  end
  return rex.layout.block {
    flavor = "com.superlogical.terminal.shell",
    options = options,
  }
end

function M.shell_window(title, cwd, command, extra_opts)
  return {
    window_label = title,
    layout = M.terminal_block(cwd, command, extra_opts),
  }
end

local function normalize_agent(raw_agent)
  local raw = type(raw_agent) == "table" and raw_agent or {}
  if raw.model ~= nil and type(raw.model) ~= "string" then
    error("agent_model must be a string", 0)
  end
  if raw.mode ~= nil and type(raw.mode) ~= "string" then
    error("agent_mode must be a string", 0)
  end
  if raw.prompt ~= nil and type(raw.prompt) ~= "string" then
    error("agent_prompt must be a string", 0)
  end

  local model = trim(raw.model or "")
  local mode = trim(raw.mode or "")
  local prompt = trim(raw.prompt or "")

  if mode ~= "" and mode ~= "plan" and mode ~= "ask" then
    error("invalid agent_mode '" .. mode .. "': expected plan or ask", 0)
  end

  local flags = {}
  if model ~= "" then
    table.insert(flags, "--model")
    table.insert(flags, model)
  end
  if mode ~= "" then
    table.insert(flags, "--mode")
    table.insert(flags, mode)
  end
  if prompt ~= "" then
    table.insert(flags, prompt)
  end

  return {
    model = model ~= "" and model or nil,
    mode = mode ~= "" and mode or nil,
    prompt = prompt ~= "" and prompt or nil,
    flags = flags,
    has_args = #flags > 0,
  }
end

function M.agent_argv(base_argv, agent)
  local argv = {}
  if base_argv == nil then
    argv = { "agent" }
  elseif type(base_argv) == "string" then
    if trim(base_argv) == "" then
      error("agent command must be non-empty", 0)
    end
    argv = { base_argv }
  elseif type(base_argv) == "table" and #base_argv > 0 then
    for i, item in ipairs(base_argv) do
      if type(item) ~= "string" or (i == 1 and trim(item) == "") then
        error("agent_argv base must be a non-empty array of strings", 0)
      end
      table.insert(argv, item)
    end
  else
    error("agent_argv base must be a command string or non-empty array of strings", 0)
  end

  local normalized = (type(agent) == "table" and type(agent.flags) == "table") and agent or normalize_agent(agent)
  for _, flag in ipairs(normalized.flags) do
    table.insert(argv, flag)
  end
  return argv
end

local function validate_launch(agent_opts, opts)
  local agent = normalize_agent(agent_opts)
  if opts and opts.layout ~= nil and type(opts.layout) ~= "function" then
    error("ws_rex.setup({ layout = ... }) must be a function", 0)
  end
  if agent.has_args and (not opts or opts.layout == nil) then
    error(
      "agent launch arguments (agent_model, agent_mode, agent_prompt) require a custom layout in ws_rex.setup({ layout = ... }); the default single-shell layout does not launch an agent",
      0
    )
  end
  return agent
end

local function default_layout(ctx)
  return {
    M.shell_window("Shell", ctx.path),
  }
end

-- Config path & discovery guidance --------------------------------------------

function M.ws_config_path()
  local from_env = trim(os.getenv("WS_CONFIG") or "")
  if from_env ~= "" then
    return expand_path(from_env)
  end
  local xdg = trim(os.getenv("XDG_CONFIG_HOME") or "")
  if xdg ~= "" then
    return expand_path(xdg) .. "/ws/config.toml"
  end
  return home_dir() .. "/.config/ws/config.toml"
end

function M.empty_picker_guidance()
  local cfg = tilde_path(M.ws_config_path())
  return "No workspaces found. Add a group to "
    .. cfg
    .. ", for example:\n\n"
    .. "[groups]\n"
    .. 'projects = "~/Projects"\n\n'
    .. "Then run `ws list` to verify."
end

-- Core workspace & session operations -----------------------------------------

function M.list(filter_opts, setup_opts)
  local argv = argv_for("list")
  if filter_opts and filter_opts.group and trim(filter_opts.group) ~= "" then
    table.insert(argv, trim(filter_opts.group))
  end
  if filter_opts and filter_opts.kind and trim(filter_opts.kind) ~= "" then
    table.insert(argv, WS_FLAGS.list.kind)
    table.insert(argv, trim(filter_opts.kind))
  end
  return run_ws_json(argv, setup_opts) or {}
end

local function interactive(ctx)
  return ctx ~= nil and (ctx.origin == "key" or ctx.origin == "palette")
end

local function select_session(ctx, sid, window_id)
  -- Even an unattended `rex do` has a client_id (the CLI connection). Queuing
  -- an app action then makes a successful create exit with "no client is targeted".
  -- Returns true, or false + err so callers can report the created ID
  -- instead of recommending a blind re-create.
  if interactive(ctx) and ctx.client_id then
    local ok, res, err = pcall(rex.client.queue, "session.select", { session_id = sid, window_id = window_id })
    if not ok then
      return false, res
    end
    if err ~= nil then
      return false, err
    end
    if res == false then
      return false, "session.select refused"
    end
  end
  return true
end

local idempotency_counter = 0

-- One idempotency key per create attempt, unique within this process
-- (timestamp + counter + table-address entropy; not a global
-- uniqueness guarantee across runtimes). Never derived from the
-- workspace path: distinct opens must create distinct sessions, so
-- the key only guards against accidental reuse, never deduplicates
-- across opens.
local function fresh_idempotency_key()
  idempotency_counter = idempotency_counter + 1
  local entropy = tostring({}):gsub("[^%w]", "")
  return table.concat({
    "ws",
    tostring(os.time()),
    tostring(os.clock()),
    tostring(idempotency_counter),
    entropy,
  }, "-")
end

local function build_create_payload(plan, agent, opts)
  assert(trim(plan.path) ~= "", "Missing workspace path")
  local layout_fn = (opts and opts.layout) or default_layout
  local layout_ctx = {
    path = plan.path,
    name = basename(plan.path),
    agent = agent,
    helpers = {
      terminal_block = M.terminal_block,
      shell_window = M.shell_window,
      agent_argv = M.agent_argv,
    },
  }

  local raw = layout_fn(layout_ctx)
  local session_label = layout_ctx.name
  local windows = raw
  if type(raw) == "table" and raw.initial_windows ~= nil then
    windows = raw.initial_windows
    if raw.label ~= nil then
      if type(raw.label) ~= "string" or trim(raw.label) == "" then
        error("layout callback label must be a non-empty string", 0)
      end
      session_label = raw.label
    end
  end

  if type(windows) ~= "table" or #windows == 0 then
    error("layout callback must return a non-empty array of Rex initial_windows", 0)
  end
  for i, win in ipairs(windows) do
    if type(win) ~= "table" or type(win.layout) ~= "table" then
      error("layout callback window[" .. tostring(i) .. "] must be a table with a Rex layout node", 0)
    end
  end

  return {
    label = session_label,
    idempotency_key = fresh_idempotency_key(),
    initial_windows = windows,
  }
end

local function reason_of(err)
  if type(err) == "table" then
    local msg = trim(err.message or "")
    local code = trim(err.code or "")
    if msg ~= "" and code ~= "" then
      return msg .. " (code=" .. code .. ")"
    end
    if msg ~= "" then
      return msg
    end
    if code ~= "" then
      return code
    end
    return "session.create failed"
  end
  return tostring(err)
end

-- The server may have committed the create and only the ack was lost.
-- There is no replay and no tracking to reconcile against; say so and
-- point at the live listing instead of guessing an outcome.
local function uncertain_create(path, reason)
  return {
    kind = "uncertain",
    path = path,
    message = "Uncertain session.create outcome ("
      .. reason
      .. "): a session may have been created for "
      .. path
      .. ". Verify with `rex ls --short=false` before opening it again.",
  }
end

-- Only these structured API errors are documented rejections of session.create.
-- A timeout, disconnected client, thrown exception or malformed response does
-- not prove creation failed; those are uncertain outcomes, never replayed.
local function rejected(err)
  local code = type(err) == "table" and err.code or tostring(err):match(" code=([%w_]+)%)$")
  return code == "bad_request" or code == "not_found" or code == "conflict"
end

-- Stateless open: validate, resolve, build the payload, create exactly
-- once, select. Duplicates are accepted by design — a second open of the
-- same workspace creates a second session. Failures return a structured
-- second value classed by outcome so wrappers (worktree create, the
-- create action) can tailor guidance:
--   pre_rpc         nothing reached Rex; reopening is safe to recommend
--   rejected        Rex conclusively refused; no session exists
--   uncertain       ack lost / malformed reply; a session may exist
--   selection_failed session exists (ID attached); never re-create blindly
local function attempt_open(ctx, target, open_opts, setup_opts, resolved_path)
  open_opts = open_opts or {}
  for key in pairs(open_opts) do
    if key ~= "agent" then
      error("unknown option: " .. tostring(key), 0)
    end
  end
  local agent = validate_launch(open_opts.agent, setup_opts)
  local path = resolved_path
  if path == nil then
    local resolved, resolved_value = pcall(workspace_path, target, setup_opts)
    if not resolved then
      return nil, { kind = "pre_rpc", path = target, target = target, message = tostring(resolved_value) }
    end
    path = resolved_value
  end
  local built, payload = pcall(build_create_payload, { path = path }, agent, setup_opts)
  if not built then
    return nil, { kind = "pre_rpc", path = path, target = target, message = tostring(payload) }
  end
  local called, created, err = pcall(rex.call, "session.create", payload)
  if not called then
    return nil, uncertain_create(path, tostring(created))
  end
  if err ~= nil then
    if rejected(err) then
      return nil, { kind = "rejected", path = path, target = target, message = reason_of(err) }
    end
    return nil, uncertain_create(path, reason_of(err))
  end
  if type(created) ~= "table" or trim(created.session_id) == "" then
    return nil, uncertain_create(path, "missing session ID in session.create response")
  end
  local sid = created.session_id
  local first = type(created.initial_windows) == "table" and created.initial_windows[1] or nil
  local window_id = type(first) == "table" and first.window_id or nil
  local selected, sel_err = select_session(ctx, sid, window_id)
  if not selected then
    return nil,
      {
        kind = "selection_failed",
        path = path,
        session_id = sid,
        message = "Session " .. sid .. " was created for " .. path .. " but selecting it failed: " .. tostring(sel_err),
      }
  end
  return { session_id = sid, path = path }
end

function M.open(ctx, target, open_opts, opts)
  local result, failure = attempt_open(ctx, target, open_opts, opts)
  if not result then
    error(failure.message, 0)
  end
  return result
end

function M.create_worktree(ctx, repo, branch, base, parent, agent_opts, setup_opts)
  repo = trim(repo)
  branch = trim(branch)
  if repo == "" then
    error("Repository target is required", 0)
  end
  if branch == "" then
    error("Branch name is required", 0)
  end

  validate_launch(agent_opts, setup_opts)

  local argv = argv_for("worktree_add")
  table.insert(argv, branch)
  table.insert(argv, WS_FLAGS.worktree_add.repo)
  table.insert(argv, repo)
  if base ~= nil and trim(base) ~= "" then
    table.insert(argv, WS_FLAGS.worktree_add.base)
    table.insert(argv, trim(base))
  end
  if parent ~= nil and trim(parent) ~= "" then
    table.insert(argv, WS_FLAGS.worktree_add.parent)
    table.insert(argv, trim(parent))
  end

  local created = run_ws_json(argv, setup_opts)
  if created == nil or created.path == nil then
    error("ws worktree add did not return a workspace path", 0)
  end

  local target = nil
  local repo_ns = repo:match("^([^:/]+):")
  if parent ~= nil and trim(parent) ~= "" then
    target = trim(parent) .. "/" .. basename(created.path)
  elseif created.group ~= nil and trim(created.group) ~= "" and created.name ~= nil and trim(created.name) ~= "" then
    target = created.group .. ":" .. created.name
  elseif repo_ns ~= nil and created.name ~= nil and trim(created.name) ~= "" then
    -- Fallback (core returned no group for the sibling): it
    -- resolves under the repo's namespace only when that group
    -- is a scan group whose root holds the sibling. An explicit
    -- group (conventionally `pins`) lists fixed paths and does
    -- not contain the new sibling. Probe resolvability instead
    -- of special-casing any group name.
    local candidate = repo_ns .. ":" .. created.name
    local probe_ok, resolved = pcall(workspace_path, candidate, setup_opts)
    if probe_ok and resolved == created.path then
      target = candidate
    end
  end
  local result, failure = attempt_open(ctx, target, { agent = agent_opts }, setup_opts, created.path)
  if not result then
    local guidance = failure.message .. "\nWorktree was created at: " .. created.path
    if (failure.kind == "pre_rpc" or failure.kind == "rejected") and failure.target ~= nil and failure.target ~= "" then
      guidance = guidance
        .. "\nFix the layout/session error and retry with: rex do workspace_session_open path="
        .. shell_quote(failure.target)
    end
    error(guidance, 0)
  end
  return result
end

-- Move a workspace to a new qualified target (`ws mv`): both
-- spellings are exact `group:name` targets (the destination may be
-- nested, `group:parent/name`). Returns the decoded moved-workspace
-- JSON; `ws` errors surface as Lua errors via run_ws_json.
function M.move_workspace(source, dest, opts)
  if trim(source) == "" or trim(dest) == "" then
    error("ws mv requires a source and a destination group:name target", 0)
  end
  local argv = argv_for("mv")
  table.insert(argv, trim(source))
  table.insert(argv, trim(dest))
  return run_ws_json(argv, opts)
end

-- Action & keybinding registration --------------------------------------------

local function icon_for_kind(kind)
  if kind == "worktree" then
    return "branch"
  end
  return "folder"
end

local function format_detail(entry)
  local parts = {}
  if entry.group ~= nil and entry.group ~= "" then
    table.insert(parts, entry.group)
  end
  if entry.kind ~= nil and entry.kind ~= "default" then
    table.insert(parts, entry.kind)
  end
  if type(entry.children) == "table" and #entry.children > 0 then
    table.insert(parts, tostring(#entry.children) .. (#entry.children == 1 and " child" or " children"))
  end

  if #parts == 0 then
    return nil
  end
  return table.concat(parts, " · ")
end

function M.setup(opts)
  opts = opts or {}
  if opts.layout ~= nil and type(opts.layout) ~= "function" then
    error("ws_rex.setup({ layout = ... }) must be a function", 0)
  end

  rex.action {
    name = "workspace_session_open",
    title = "Open Workspace Session (Target)",
    description = "Create a new Rex session for the given workspace target (group:name; always creates; duplicates allowed).",
    args = {
      path = "string",
      agent_model = "string?",
      agent_mode = "string?",
      agent_prompt = "string?",
    },
    run = function(ctx, args)
      for key in pairs(args) do
        if key ~= "path" and key ~= "agent_model" and key ~= "agent_mode" and key ~= "agent_prompt" then
          error("unknown option: " .. tostring(key), 0)
        end
      end
      return M.open(ctx, args.path, {
        agent = {
          model = args.agent_model,
          mode = args.agent_mode,
          prompt = args.agent_prompt,
        },
      }, opts)
    end,
  }

  rex.action {
    name = "workspace_session_picker",
    title = "Open Workspace Session",
    description = "Choose a workspace and create a new Rex session for it.",
    keywords = "workspace project repo worktree switch open",
    run = function(ctx)
      local entries = M.list(nil, opts)
      if #entries == 0 then
        error(M.empty_picker_guidance(), 0)
      end

      local items = {}
      for _, entry in ipairs(entries) do
        table.insert(items, {
          id = qualified_target(entry),
          title = entry.name,
          subtitle = tilde_path(entry.path),
          icon = icon_for_kind(entry.kind),
          detail = format_detail(entry),
        })
      end

      local chosen, why, detail = rex.ui.pick {
        title = "Open Workspace Session",
        placeholder = "Filter workspaces…",
        items = items,
      }
      if chosen == nil then
        if why == "cancelled" then
          return
        end
        error("Workspace picker failed (" .. tostring(why) .. (detail and (": " .. detail) or "") .. ")", 0)
      end

      return M.open(ctx, chosen, nil, opts)
    end,
  }

  rex.action {
    name = "workspace_session_create",
    title = "New Workspace Session",
    description = "Create a new workspace directory (optionally with git init) and open its Rex session.",
    keywords = "workspace new create scratch folder repo session",
    run = function(ctx)
      local group_items = {}
      for _, gname in ipairs(configured_groups(opts)) do
        table.insert(group_items, { id = gname, title = gname, icon = "folder" })
      end
      if #group_items == 0 then
        error("No ws groups configured; add a [groups] entry to your ws config before creating a workspace", 0)
      end

      local group_choice, why, detail = rex.ui.pick {
        title = "New Workspace: Choose Group",
        placeholder = "Select group…",
        items = group_items,
      }
      if group_choice == nil then
        if why == "cancelled" then
          return
        end
        error("Group picker failed (" .. tostring(why) .. (detail and (": " .. detail) or "") .. ")", 0)
      end

      local workspace_name, input_why, input_detail = rex.ui.input {
        title = "New Workspace Name (" .. group_choice .. ")",
        placeholder = "my-idea",
      }
      if workspace_name == nil then
        if input_why == "cancelled" then
          return
        end
        error(
          "Workspace name prompt failed ("
            .. tostring(input_why)
            .. (input_detail and (": " .. input_detail) or "")
            .. ")",
          0
        )
      end

      local git_choice, git_why = rex.ui.pick {
        title = "Initialize git repository?",
        placeholder = "Select workspace kind…",
        items = {
          {
            id = "default",
            title = "Plain directory",
            subtitle = "No git repository (can git init later)",
            icon = "folder",
          },
          { id = "git", title = "Git repository", subtitle = "Run git init -b main", icon = "branch" },
        },
      }
      if git_choice == nil then
        if git_why == "cancelled" then
          return
        end
        return
      end

      local argv = argv_for("create")
      table.insert(argv, group_choice .. ":" .. trim(workspace_name))
      if git_choice == "git" then
        table.insert(argv, WS_FLAGS.create.git)
      end

      local created = run_ws_json(argv, opts)
      local target = group_choice .. ":" .. trim(workspace_name)
      local res, failure = attempt_open(ctx, target, nil, opts, created.path)
      if not res then
        local guidance = failure.message .. "\nWorkspace directory was created at: " .. created.path
        if failure.kind == "pre_rpc" or failure.kind == "rejected" then
          guidance = guidance
            .. "\nFix the layout/session error and retry with: rex do workspace_session_open path="
            .. shell_quote(target)
        end
        error(guidance, 0)
      end
      return res
    end,
  }

  rex.action {
    name = "worktree_session_create",
    title = "Create Worktree Session (Target)",
    description = "Create a git worktree via ws and open a Rex session for it.",
    args = {
      repo = "string",
      branch = "string",
      base = "string?",
      parent = "string?",
      agent_model = "string?",
      agent_mode = "string?",
      agent_prompt = "string?",
    },
    run = function(ctx, args)
      return M.create_worktree(ctx, args.repo, args.branch, args.base, args.parent, {
        model = args.agent_model,
        mode = args.agent_mode,
        prompt = args.agent_prompt,
      }, opts)
    end,
  }

  rex.action {
    name = "workspace_move",
    title = "Move Workspace (Target)",
    description = "Move a workspace to a new qualified target via ws mv (group:name, optionally nested group:parent/name).",
    keywords = "workspace move rename regroup",
    args = {
      source = "string",
      dest = "string",
    },
    run = function(_ctx, args)
      for key in pairs(args) do
        if key ~= "source" and key ~= "dest" then
          error("unknown option: " .. tostring(key), 0)
        end
      end
      return M.move_workspace(args.source, args.dest, opts)
    end,
  }

  rex.action {
    name = "worktree_session_new",
    title = "New Worktree Session",
    description = "Create a sibling git worktree for a repo and open its Rex session.",
    keywords = "worktree branch new create session",
    run = function(ctx)
      local repos = M.list({ kind = "repo" }, opts)
      if #repos == 0 then
        error("No git repositories found.\n\n" .. M.empty_picker_guidance(), 0)
      end

      local items = {}
      for _, entry in ipairs(repos) do
        table.insert(items, {
          id = qualified_target(entry),
          title = entry.name,
          subtitle = tilde_path(entry.path),
          icon = "folder",
          detail = entry.group,
        })
      end

      local repo_target, why, detail = rex.ui.pick {
        title = "New Worktree: Choose Repository",
        placeholder = "Filter repositories…",
        items = items,
      }
      if repo_target == nil then
        if why == "cancelled" then
          return
        end
        error("Repository picker failed (" .. tostring(why) .. (detail and (": " .. detail) or "") .. ")", 0)
      end

      local branch, input_why, input_detail = rex.ui.input {
        title = "New Worktree Branch (" .. repo_target .. ")",
        placeholder = "feat/my-branch",
      }
      if branch == nil then
        if input_why == "cancelled" then
          return
        end
        error(
          "Branch prompt failed (" .. tostring(input_why) .. (input_detail and (": " .. input_detail) or "") .. ")",
          0
        )
      end

      return M.create_worktree(ctx, repo_target, branch, nil, nil, nil, opts)
    end,
  }

  local bindings = opts.bindings
  if bindings == nil then
    bindings = {
      picker = "ctrl+shift+[KeyP]",
      worktree_new = "ctrl+shift+[KeyW]",
    }
  end

  if type(bindings) == "table" then
    if bindings.picker then
      rex.bind(bindings.picker, "workspace_session_picker")
    end
    if bindings.worktree_new then
      rex.bind(bindings.worktree_new, "worktree_session_new")
    end
    if bindings.create then
      rex.bind(bindings.create, "workspace_session_create")
    end
  end
end

return M
