-- Rex integration for `ws` (workspace & worktree sessions).
--
-- Usage in ~/.config/rex/init.lua:
--   require("ws_rex").setup()
--
-- `ws` owns on-disk workspace discovery, creation, worktree lifecycle, and
-- removal guardrails. This adapter owns terminal lifecycle and layout.
-- Only SQLite persistence is delegated to the bundled `ws-rex-helper`.

local M = {}

-- Bound by `ws rex setup` (or the installer), independent of GUI PATH.
-- Setup embeds this exact template, removes the two `nil`
-- placeholder lines below, and prepends the artifact preamble:
-- banner, metadata (template/body SHA-256 covering the binding
-- assignments too), and the quoted absolute-path binding literals
-- that `ws rex status` verifies byte-for-byte. Keep the placeholder
-- lines verbatim: the installer removes them by line prefix.
local PACKAGED_WS_BIN = nil
local PACKAGED_STORE_BIN = nil

-- GENERATED-BEGIN: argv prefixes and flag spellings from the ws-core registry (codegen.rs). Do not edit by hand; regenerate with: cargo run -p ws-gen -- rex-lua
local WS_COMMANDS = {
    list = { "list" },
    info = { "info" },
    path = { "path" },
    create = { "create" },
    child_add = { "child", "add" },
    child_rm = { "child", "rm" },
    worktree_add = { "worktree", "add" },
    worktree_rm = { "worktree", "rm" },
    rm = { "rm" },
    status = { "status" },
    doctor = { "doctor" },
}

local WS_FLAGS = {
    list = { group = "--group", kind = "--kind" },
    info = {},
    path = {},
    create = { group = "--group", git = "--git" },
    child_add = { parent = "--parent", owned = "--owned" },
    child_rm = { parent = "--parent", delete = "--delete", force = "--force", dry_run = "--dry-run" },
    worktree_add = { repo = "--repo", base = "--base", dest = "--dest", parent = "--parent" },
    worktree_rm = { force = "--force", dry_run = "--dry-run" },
    rm = { recursive = "--recursive", force = "--force", dry_run = "--dry-run" },
    status = {},
    doctor = {},
}

local function argv_for(key)
    local argv = {}
    for _, a in ipairs(WS_COMMANDS[key]) do
        table.insert(argv, a)
    end
    return argv
end
-- GENERATED-END

local function home_dir()
  return os.getenv("HOME") or ""
end

local function trim(s)
  if type(s) ~= "string" then return "" end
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
  if cleaned == "" then return "/" end
  return cleaned:match("([^/]+)$") or cleaned
end

local function dirname(path)
  if type(path) ~= "string" then return nil end
  return path:match("^(.*)/[^/]+$")
end

local function ws_bin(opts)
  local explicit = trim(opts and opts.ws_bin)
  if explicit == "" then explicit = trim(os.getenv("WS_BIN")) end
  if explicit ~= "" then return expand_path(explicit) end
  assert(PACKAGED_WS_BIN, "Run ws-rex setup to bind the ws executable")
  return PACKAGED_WS_BIN
end

local function store_bin(opts)
  local explicit = trim(opts and opts.store_bin)
  if explicit == "" then explicit = trim(os.getenv("WS_REX_HELPER")) end
  if explicit ~= "" then return expand_path(explicit) end
  assert(PACKAGED_STORE_BIN, "Run ws-rex setup to bind the store helper")
  return PACKAGED_STORE_BIN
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
  if wb:sub(1, 1) == "/" then add_dir(dirname(wb)) end
  if PACKAGED_STORE_BIN and PACKAGED_STORE_BIN:sub(1, 1) == "/" then
    add_dir(dirname(PACKAGED_STORE_BIN))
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
-- `exec` remains as the raising adapter for callers that want stdout.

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
  if result.ok then return result.stdout end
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

local function workspace_path(target, opts, allow_missing)
  if trim(target) == "" then error("Workspace path is required", 0) end
  local path_cmd = { ws_bin(opts) }
  for _, a in ipairs(argv_for("path")) do table.insert(path_cmd, a) end
  -- Lenient resolution (canonicalizing the surviving prefix of a
  -- missing absolute path) is a resolver, so it lives in core behind
  -- `ws path --lenient`; adapters never implement resolvers.
  if allow_missing then table.insert(path_cmd, "--lenient") end
  table.insert(path_cmd, target)
  local out = exec(path_cmd, nil, opts)
  return (out:gsub("\n$", ""))
end

local function run_ws_json(argv, opts)
  local cmd = { ws_bin(opts) }
  for _, arg in ipairs(argv) do table.insert(cmd, arg) end
  table.insert(cmd, "--json")
  return exec_json(cmd, nil, opts)
end

-- Structured ws call: like run_ws_json, but failures return
-- { ok = false, diag, message } instead of raising, so callers can
-- branch on diagnostics (e.g. partial-removal `details.completed`)
-- without re-parsing error strings.
local function run_ws_call(argv, opts)
  local cmd = { ws_bin(opts) }
  for _, arg in ipairs(argv) do table.insert(cmd, arg) end
  table.insert(cmd, "--json")
  local result = client_exec(cmd, nil, opts)
  if not result.ok then return result end
  local out = trim(result.stdout)
  if out == "" then return { ok = true, value = nil } end
  local decoded, dec_err = rex.json.decode(out)
  if dec_err ~= nil then
    return { ok = false, message = "Invalid JSON from " .. cmd[1] .. ": " .. tostring(dec_err) }
  end
  return { ok = true, value = decoded }
end

-- Layout helpers & launch argument validation ---------------------------------

function M.terminal_block(cwd, command, extra_opts)
  local options = { cwd = cwd }
  if command ~= nil then options.command = command end
  if type(extra_opts) == "table" then
    for k, v in pairs(extra_opts) do options[k] = v end
  end
  return rex.layout.block{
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
    if trim(base_argv) == "" then error("agent command must be non-empty", 0) end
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

  local normalized = (type(agent) == "table" and type(agent.flags) == "table")
    and agent or normalize_agent(agent)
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
  if from_env ~= "" then return expand_path(from_env) end
  local xdg = trim(os.getenv("XDG_CONFIG_HOME") or "")
  if xdg ~= "" then return expand_path(xdg) .. "/ws/config.toml" end
  return home_dir() .. "/.config/ws/config.toml"
end

function M.empty_picker_guidance()
  local cfg = tilde_path(M.ws_config_path())
  return "No workspaces found. Add a group or pin to " .. cfg .. ", for example:\n\n"
    .. "[groups]\n"
    .. "projects = \"~/Projects\"\n\n"
    .. "pins = [\"~/dotfiles\"]\n\n"
    .. "Then run `ws list` to verify."
end

-- Private SQLite primitives; the store never calls ws or Rex.
local function store(opts, server, op, fields)
  fields = fields or {}
  fields.server = server.id
  local cmd = { store_bin(opts), op }
  local result = exec_json(cmd, rex.json.encode(fields), opts)
  if type(result) ~= "table" then error("Missing registry result for " .. op, 0) end
  return result
end

-- Coordinator capability probe --------------------------------------------------
-- The helper's `probe` operation is side-effect-free (no registry
-- open, no HOME needed) and reports the protocol version, the
-- operation list, and capability markers. The coordinated flow
-- (revision-bound prepare_open, generation-bound settlement) needs
-- protocol 3 AND both capability markers: a protocol-2 helper
-- still speaks the old coordinator dialect and must use the legacy
-- per-operation flow, so mixed-version installs keep working
-- during the rollout. Transport failures and malformed responses
-- are NOT cached (the next open re-probes); only a definitive
-- parseable answer is cached per store binary for this process.
local coordinator_cache = {}

local function has_capability(result, name)
  if type(result.capabilities) ~= "table" then return false end
  for _, cap in ipairs(result.capabilities) do
    if cap == name then return true end
  end
  return false
end

local function coordinator_available(opts)
  local bin = store_bin(opts)
  local cached = coordinator_cache[bin]
  if cached ~= nil then return cached end
  local ok, result = pcall(function() return exec_json({ bin, "probe" }, "{}", opts) end)
  if not (ok and type(result) == "table" and type(result.protocol) == "number") then
    return false
  end
  local available = result.protocol >= 3
    and has_capability(result, "revision_bound_prepare")
    and has_capability(result, "generation_settlement")
  coordinator_cache[bin] = available
  return available
end

local function rpc(method, args)
  local result, err = rex.call(method, args)
  if err or type(result) ~= "table" then error(method .. ": " .. tostring(err or "missing response"), 0) end
  return result
end

local function server_scope()
  local status = rpc("server.status")
  local id = status.instance_id
  if trim(id) == "" then error("server.status did not return instance_id", 0) end
  for _, listener in ipairs(status.listeners or {}) do
    if listener.primary and (listener.transport == "unix" or listener.transport == "named_pipe")
      and trim(status.host_id) ~= "" and trim(listener.endpoint) ~= "" then
      return { id = id, lineage = rex.json.encode({ status.host_id, listener.endpoint }) }
    end
  end
  return { id = id }
end

-- Preview.27 exposes rex.sleep to `rex do` scripts but not init.lua actions.
-- In that runtime, wait on a child process (not a Lua busy loop).
local function pause(seconds, opts)
  if type(rex.sleep) == "function" then return rex.sleep(seconds) end
  local res, err = rex.exec({ "/bin/sleep", tostring(seconds) }, { env = exec_env(opts) })
  if err or not res or not res.ok then error("Could not wait to recheck workspace sessions: " .. tostring(err), 0) end
end

local function snapshot(opts, server)
  for attempt = 1, 16 do
    local rev = store(opts, server, "revision", { lineage = server.lineage }).revision
    if type(rev) ~= "number" then error("Missing session registry revision", 0) end
    -- Rex can return null (nil in Lua) when there are no sessions. Never
    -- substitute an empty list for a failed session.list call.
    local live = rpc("session.list").sessions
    if live == nil then live = {} end
    -- Pass through the list for validation at the helper boundary; filtering
    -- malformed records here could turn a bad response into a destructive prune.
    local result = store(opts, server, "snapshot", { revision = rev, live = live })
    if result.status == "ok" then return result, live end
    if result.status ~= "retry" then error("Invalid registry snapshot", 0) end
    if attempt < 16 then pause(0.05, opts) end
  end
  error("Session mappings kept changing; retry the action", 0)
end

function M.session_index(opts, server)
  if type(server) == "string" then server = { id = server } end
  local result, live = snapshot(opts, server or server_scope())
  local mappings = result.mappings
  local idx = { revision = result.revision, mappings = mappings, all_by_path = {}, by_path = {}, by_session = {}, by_label = {}, live_by_id = {} }
  for _, s in ipairs(live) do
    idx.live_by_id[s.session_id] = s.label
    idx.by_label[s.label] = idx.by_label[s.label] or s.session_id
  end
  for _, m in ipairs(mappings) do
    local group = idx.all_by_path[m.path] or {}
    table.insert(group, m)
    idx.all_by_path[m.path] = group
    idx.by_path[m.path] = #group == 1 and m or nil
    idx.by_session[m.session_id] = m.path
  end
  return idx
end

-- Core workspace & session operations -----------------------------------------

function M.list(filter_opts, setup_opts)
  local argv = argv_for("list")
  if filter_opts and filter_opts.group and trim(filter_opts.group) ~= "" then
    table.insert(argv, WS_FLAGS.list.group)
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

local function exact(idx, path, sid)
  if idx.by_session[sid] ~= path then
    error("Session " .. tostring(sid) .. " is not mapped to " .. tostring(path) .. " on this server", 0)
  end
  return { status = "select", path = path, session_id = sid }
end

local function choose(ctx, opts, server, idx, path, sid, op)
  if sid then return exact(idx, path, sid) end
  local matches = idx.all_by_path[path] or {}
  if #matches == 0 then return { status = "absent", path = path } end
  if #matches == 1 then return exact(idx, path, matches[1].session_id) end
  table.sort(matches, function(a, b) return a.session_id < b.session_id end)
  if not interactive(ctx) then return { status = "ambiguous", path = path, candidates = matches } end
  local items = {}
  for _, m in ipairs(matches) do
    table.insert(items, { id = m.session_id, title = m.label, subtitle = m.session_id })
  end
  local sid, why, detail = rex.ui.pick{
    title = "Choose session to " .. op .. ": " .. path, items = items,
  }
  if sid == nil then
    if why == "cancelled" then return nil end
    error("Session picker failed: " .. tostring(detail or why), 0)
  end
  -- Revalidate the exact ID/path after the user has spent time in a picker.
  return exact(M.session_index(opts, server), path, sid)
end

local function select_session(ctx, sid, window_id)
  -- Even an unattended `rex do` has a client_id (the CLI connection). Queuing
  -- an app action then makes a successful create exit with "no client is targeted".
  if interactive(ctx) and ctx.client_id then
    rex.client.queue("session.select", { session_id = sid, window_id = window_id })
  end
end

local function build_create_payload(plan, agent, is_new, opts)
  assert(trim(plan.token) ~= "" and trim(plan.path) ~= "", "Missing creation token or path")
  local layout_fn = (opts and opts.layout) or default_layout
  local layout_ctx = {
    path = plan.path,
    name = basename(plan.path),
    new = is_new == true,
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
    idempotency_key = plan.token,
    initial_windows = windows,
  }
end

local function recover(plan, cause, sid, extra)
  local args = { path = plan.path, session_id = sid or "<exact Rex session ID>" }
  if not extra then args.token = plan.token end
  error(tostring(cause) .. "\nWorkspace: " .. plan.path .. "\nCreate token: " .. plan.token
    .. "\nVerify the exact live ID with `rex ls --short=false` on this server. To associate it, run "
    .. "`rex do workspace_session_associate --args -` and supply JSON:\n" .. rex.json.encode(args), 0)
end

-- Only these structured API errors are documented rejections of session.create.
-- A timeout, disconnected client, thrown exception or malformed response does
-- not prove creation failed. Never release or replay that token on a later call.
local function rejected(err)
  local code = type(err) == "table" and err.code or tostring(err):match(" code=([%w_]+)%)$")
  return code == "bad_request" or code == "not_found" or code == "conflict"
end

-- `coordinated` selects the Rust coordinator's settle/reconcile
-- transitions; the legacy flow records/releases directly. The host
-- sequencing around the create call (payload build, ack-loss
-- replay, confirmation checks) is identical in both modes.
local function finish_create(ctx, opts, server, plan, new, agent, coordinated)
  -- Generation-bound settlement applies only to creations the
  -- coordinator authorized itself (plan carries the generation it
  -- issued). Legacy claims and the token-only --new flow settle
  -- with the plain record/release operations.
  local via_coordinator = coordinated and plan.generation ~= nil
  local reservation = { path = plan.path }
  if not new then reservation.token = plan.token end
  if plan.generation ~= nil then reservation.generation = plan.generation end
  local built, payload = pcall(build_create_payload, plan, agent, new, opts)
  local called, created, err
  local started = os.time()
  if built then called, created, err = pcall(rex.call, "session.create", payload) end
  if not built or (called and err and rejected(err)) then
    local reason = not built and payload or err
    if not new then
      -- A conclusive rejection (or a payload that never reached
      -- Rex) reconciles the claim: the coordinator releases it iff
      -- this token is still the current claim for the path.
      local released, r
      if via_coordinator then
        released, r = pcall(store, opts, server, "reconcile_claim",
          { path = plan.path, token = plan.token, generation = plan.generation, verdict = "rejected" })
      else
        released, r = pcall(store, opts, server, "release", reservation)
      end
      if not released or not r.released then
        error(tostring(reason) .. "; failed to release reservation " .. plan.token .. " for "
          .. plan.path .. ": " .. (released and "claim no longer matches" or tostring(r)), 0)
      end
    end
    error(reason, 0)
  end
  local function confirmed()
    return called and not err and type(created) == "table" and trim(created.session_id) ~= ""
  end
  -- Rex's session.create is safe to retry with the same
  -- idempotency_key: its schema promises a repeat of an earlier
  -- successful call (same method, same principal, a short time
  -- later) creates nothing and returns the earlier response.
  -- Verified against a disposable server (rex 0.1.0-preview.27,
  -- api 31): same-key repeats at 0s and 5s returned the same
  -- session; a new key created a new one. So when the first
  -- attempt threw or returned an error (transport-uncertain: the
  -- server may have committed and the ack was lost), replay it
  -- exactly once, immediately, same payload. A malformed but
  -- returned response is not replayed — it goes to recover().
  -- os.time() granularity bounds the window to <2s of wall time,
  -- inside the verified dedup window. Never replay on a later
  -- call: that would be the cross-call speculative create the
  -- creation rules forbid.
  local elapsed = os.time() - started
  local uncertain = (not called) or err ~= nil
  if not confirmed() and uncertain and elapsed >= 0 and elapsed <= 1 then
    called, created, err = pcall(rex.call, "session.create", payload)
  end
  if not confirmed() then
    recover(plan, "Unconfirmed session.create: " .. tostring(err or (not called and created) or "missing session ID"), nil, new)
  end

  reservation.session_id = created.session_id
  local recorded, reason
  if via_coordinator then
    recorded, reason = pcall(store, opts, server, "settle_create", reservation)
  else
    recorded, reason = pcall(store, opts, server, "record", reservation)
  end
  if not recorded then recover(plan, reason, created.session_id, new) end
  local first = created.initial_windows and created.initial_windows[1]
  select_session(ctx, created.session_id, first and first.window_id)
  return { session_id = created.session_id, path = plan.path, existing = false }
end

-- Picker policy for coordinator `candidates`: several live mappings
-- exist for one path. Choosing among them is a UI decision, so it
-- stays in the adapter; the coordinator only enumerated them. After
-- a pick, revalidate exactly like the legacy flow — a fresh session
-- index plus exact() — because the user may have spent time in the
-- picker while registry state changed. Returns the open result, nil
-- on picker cancel, or {status="ambiguous", ...} unattended.
local function choose_candidates(ctx, opts, server, path, candidates, op)
  local matches = {}
  for _, m in ipairs(candidates) do matches[#matches + 1] = m end
  table.sort(matches, function(a, b) return a.session_id < b.session_id end)
  if not interactive(ctx) then return { status = "ambiguous", path = path, candidates = matches } end
  local items = {}
  for _, m in ipairs(matches) do
    table.insert(items, { id = m.session_id, title = m.label, subtitle = m.session_id })
  end
  local sid, why, detail = rex.ui.pick{
    title = "Choose session to " .. op .. ": " .. path, items = items,
  }
  if sid == nil then
    if why == "cancelled" then return nil end
    error("Session picker failed: " .. tostring(detail or why), 0)
  end
  local validated = exact(M.session_index(opts, server), path, sid)
  select_session(ctx, validated.session_id)
  return { session_id = validated.session_id, path = path, existing = true }
end

function M.open(ctx, target, open_opts, opts)
  open_opts = open_opts or {}
  local agent = validate_launch(open_opts.agent, opts)
  local path = workspace_path(target, opts)
  local sid = open_opts.session_id
  local new = open_opts.new == true
  if new and sid then error("new and session_id cannot be used together", 0) end
  local server = server_scope()
  -- When the helper exposes the coordinated protocol, prepare_open
  -- owns the snapshot/mapping/claim decisions and this adapter only
  -- drives the host. Explicit session_id and --new keep the legacy
  -- flow below: exact-ID matching and token-only creation are
  -- host-local policy.
  local coordinated = coordinator_available(opts)
  for attempt = 1, 24 do
    if coordinated and not new and not sid then
      -- Read the revision BEFORE listing sessions: the coordinator
      -- only accepts the live list bound to this revision, so a
      -- stale listing answers "retry" instead of deciding on data
      -- older than the registry state it was compared against.
      local observed = store(opts, server, "revision", { lineage = server.lineage }).revision
      local live = rpc("session.list").sessions
      if live == nil then live = {} end
      local prep = store(opts, server, "prepare_open",
        { lineage = server.lineage, path = path, live = live, revision = observed })
      if prep.status == "mapped" then
        select_session(ctx, prep.session_id)
        return { session_id = prep.session_id, path = path, existing = true }
      elseif prep.status == "candidates" then
        return choose_candidates(ctx, opts, server, path, prep.candidates or {}, "open")
      elseif prep.status == "create" then
        -- The claim is already persisted registry-side; only now
        -- may the host create, under that token.
        return finish_create(ctx, opts, server,
          { token = prep.token, path = path, generation = prep.generation }, false, agent, true)
      elseif prep.status == "uncertain" then
        -- Uncertain outcomes (timeouts, malformed responses, aged
        -- claims) are never reconciled here: surface recovery.
        recover({ token = prep.token, path = path }, "A previous session creation has an unknown outcome.")
      elseif prep.status == "wait" then
        if attempt < 24 then pause(0.25, opts) end
      elseif prep.status == "retry" then
        -- The observed revision moved under the live listing;
        -- re-observe and re-list immediately.
      else
        error("Unexpected prepare_open result: " .. tostring(prep.status), 0)
      end
    else
      local idx = M.session_index(opts, server)
      if new then
        local token = store(opts, server, "token").token
        return finish_create(ctx, opts, server, { token = token, path = path }, true, agent, coordinated)
      end
      local choice = choose(ctx, opts, server, idx, path, sid, "open")
      if not choice or choice.status == "ambiguous" then return choice end
      if choice.status == "select" then
        select_session(ctx, choice.session_id)
        return { session_id = choice.session_id, path = path, existing = true }
      end
      local claim = store(opts, server, "reserve", { path = path, revision = idx.revision })
      claim.path = path
      if claim.status == "create" then
        return finish_create(ctx, opts, server, claim, false, agent, coordinated)
      elseif claim.status == "uncertain" then
        recover(claim, "A previous session creation has an unknown outcome.")
      elseif claim.status == "wait" then
        if attempt < 24 then pause(0.25, opts) end
      elseif claim.status ~= "retry" then
        error("Unexpected reservation result: " .. tostring(claim.status), 0)
      end
    end
  end
  error("Another open is still pending for " .. path .. "; retry ordinary open.", 0)
end

local function forget(opts, server, path, sid)
  local result = store(opts, server, "forget", { path = path, session_id = sid })
  if not result.forgotten then error("Mapping no longer matches " .. sid .. " at " .. path, 0) end
end

local function close_mapped(opts, server, path, sid)
  local args = { session_id = sid }
  -- Rex requires the calling connection to be attached before destroy.
  local ok, err = pcall(function() rpc("session.attach", args); rpc("session.destroy", args) end)
  local result = { path = path, session_destroyed = ok }
  if ok then
    ok, err = pcall(forget, opts, server, path, sid)
  end
  if not ok then result.error = tostring(err) end
  return result
end

function M.close(target, sid, opts, ctx, server)
  if target == nil and trim(sid) == "" then error("Close needs a workspace path or a mapped session ID", 0) end
  local path = target ~= nil and workspace_path(target, opts, true) or nil
  server = server or server_scope()
  local idx = M.session_index(opts, server)
  if not path then
    path = idx.by_session[sid]
    if not path then
      if idx.live_by_id[sid] then error("Unmanaged session: " .. sid, 0) end
      return { session_destroyed = false }
    end
  end
  local choice = choose(ctx, opts, server, idx, path, sid, "close")
  if not choice or choice.status == "ambiguous" then return choice end
  if choice.status == "absent" then return { path = path, session_destroyed = false } end
  return close_mapped(opts, server, path, choice.session_id)
end

function M.create_worktree(ctx, repo, branch, base, parent, agent_opts, setup_opts)
  repo = trim(repo)
  branch = trim(branch)
  if repo == "" then error("Repository target is required", 0) end
  if branch == "" then error("Branch name is required", 0) end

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

  local ok, result = pcall(M.open, ctx, created.path, { agent = agent_opts }, setup_opts)
  if not ok then
    error(
      tostring(result)
        .. "\nWorktree was created at: " .. created.path
        .. "\nFix the layout/session error and retry with: rex do workspace_session_open path=" .. created.path,
      0
    )
  end
  return result
end

local function under(path, roots)
  for _, root in ipairs(roots) do
    local prefix = root:gsub("/+$", "") .. "/"
    if path == root or path:sub(1, #prefix) == prefix then return true end
  end
  return false
end

-- Removal (plan semantics, docs/rust-mutations.md): preview with
-- `ws rm --dry-run --json`, execute once, then forget associations only for
-- confirmed physical effects. Terminals stay open unless the caller passes
-- close_sessions=true; closing is by exact session ID only.
local function physical_roots(actions)
  local roots = {}
  for _, a in ipairs(actions or {}) do
    if a.kind == "remove_dir" or a.kind == "remove_worktree" then
      table.insert(roots, a.path)
    end
  end
  return roots
end

local function rm_argv(target, rm_opts, dry_run)
  local argv = argv_for("rm")
  table.insert(argv, target)
  if dry_run then table.insert(argv, WS_FLAGS.rm.dry_run) end
  if rm_opts.recursive then table.insert(argv, WS_FLAGS.rm.recursive) end
  if rm_opts.force then table.insert(argv, WS_FLAGS.rm.force) end
  return argv
end

local function execute_removal(target, rm_opts, opts, server)
  local preview = run_ws_json(rm_argv(target, rm_opts, true), opts)
  local idx = M.session_index(opts, server)
  local roots = physical_roots(preview.actions)
  local result = {
    path = preview.target, removed = false, partial = false,
    session_destroyed = false, preview = preview, sessions = {},
  }
  local eligible = {}
  for _, m in ipairs(idx.mappings) do
    local row = { path = m.path, session_id = m.session_id, label = m.label, session_destroyed = false }
    if under(m.path, roots) then
      table.insert(eligible, row)
    else
      row.skipped = "path not removed"
    end
    table.insert(result.sessions, row)
  end

  -- Execute once. On failure, a `partial` diagnostic still confirms the
  -- effects in details.completed; every other failure confirms nothing.
  local confirmed, failure = {}, nil
  local call = run_ws_call(rm_argv(target, rm_opts, false), opts)
  if call.ok and type(call.value) == "table" then
    result.removed = call.value.removed == true
    result.path = call.value.path or result.path
    for _, e in ipairs(call.value.effects or {}) do
      if e.kind == "remove_dir" or e.kind == "remove_worktree" then
        table.insert(confirmed, e.path)
      end
    end
  else
    local diag = call.diag
    if diag and diag.code == "partial" and type(diag.details) == "table" then
      result.partial = true
      failure = diag
      for _, e in ipairs(diag.details.completed or {}) do
        if type(e) == "table" and (e.kind == "remove_dir" or e.kind == "remove_worktree") then
          table.insert(confirmed, e.path)
        end
      end
      result.removed = #confirmed > 0
    else
      failure = diag or call.message
    end
  end
  if type(failure) == "table" then
    result.error = failure.message or failure.code or "removal failed"
  elseif failure ~= nil then
    result.error = tostring(failure)
  end

  local close = rm_opts.close_sessions == true
  local closed = 0
  for _, row in ipairs(eligible) do
    if not under(row.path, confirmed) then
      row.skipped = "path not removed"
    else
      local pok, err = pcall(function()
        -- Revalidate against a fresh index: the mapping must still be the
        -- exact session for this exact path before forgetting/closing.
        exact(M.session_index(opts, server), row.path, row.session_id)
        if close then
          local r = close_mapped(opts, server, row.path, row.session_id)
          row.session_destroyed, row.error = r.session_destroyed, r.error
          if r.session_destroyed then closed = closed + 1 end
        else
          forget(opts, server, row.path, row.session_id)
          row.detached = true
        end
      end)
      if not pok then row.error = tostring(err) end
    end
  end
  result.session_destroyed = close and #eligible > 0 and closed == #eligible
  return result
end

function M.remove(target, rm_opts, opts)
  if trim(target) == "" then error("Workspace path is required", 0) end
  rm_opts = rm_opts or {}
  local server = server_scope()
  return execute_removal(target, rm_opts, opts, server)
end

-- Action & keybinding registration --------------------------------------------

local function icon_for_kind(kind)
  if kind == "worktree" then return "branch" end
  return "folder"
end

local function format_detail(entry, idx)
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

  local matches = idx.all_by_path[entry.path] or {}
  if #matches > 1 then
    table.insert(parts, tostring(#matches) .. " open sessions")
  elseif #matches == 1 then
    local open_info = matches[1]
    if open_info.label ~= "" and open_info.label ~= entry.name then
      table.insert(parts, "open: " .. open_info.label)
    else
      table.insert(parts, "open")
    end
  end

  if #parts == 0 then return nil end
  return table.concat(parts, " · ")
end

function M.setup(opts)
  opts = opts or {}
  if opts.layout ~= nil and type(opts.layout) ~= "function" then
    error("ws_rex.setup({ layout = ... }) must be a function", 0)
  end

  rex.action{
    name = "workspace_session_open",
    title = "Open Workspace Session (Path)",
    description = "Open or switch to a Rex workspace session for the given directory.",
    args = {
      path = "string",
      agent_model = "string?",
      agent_mode = "string?",
      agent_prompt = "string?",
      new = "boolean?",
      session_id = "string?",
    },
    run = function(ctx, args)
      return M.open(ctx, args.path, {
        new = args.new,
        session_id = args.session_id,
        agent = {
          model = args.agent_model,
          mode = args.agent_mode,
          prompt = args.agent_prompt,
        },
      }, opts)
    end,
  }

  rex.action{
    name = "workspace_session_close",
    title = "Close Workspace Session (Path)",
    description = "Close a mapped session by workspace path or exact Rex session ID.",
    args = {
      path = "string?",
      session_id = "string?",
    },
    run = function(ctx, args)
      return M.close(args.path, args.session_id, opts, ctx)
    end,
  }

  rex.action{
    name = "workspace_session_associate",
    title = "Associate Workspace with Rex Session",
    description = "Bind an exact live session ID to a workspace; provide its reservation token for recovery.",
    args = { path = "string", session_id = "string", token = "string?" },
    run = function(_, args)
      local path = workspace_path(args.path, opts)
      local server = server_scope()
      if not M.session_index(opts, server).live_by_id[args.session_id] then
        error("Associate requires an exact live session ID", 0)
      end
      store(opts, server, "record", { path = path, session_id = args.session_id, token = args.token })
      return { status = "ok", path = path, session_id = args.session_id }
    end,
  }

  rex.action{
    name = "workspace_session_picker",
    title = "Open Workspace Session",
    description = "Choose a workspace and open or reuse its configured session.",
    keywords = "workspace project repo worktree switch open",
    run = function(ctx)
      local entries = M.list(nil, opts)
      if #entries == 0 then
        error(M.empty_picker_guidance(), 0)
      end

      local idx = M.session_index(opts)
      local items = {}
      for _, entry in ipairs(entries) do
        table.insert(items, {
          id = entry.path,
          title = entry.name,
          subtitle = tilde_path(entry.path),
          icon = icon_for_kind(entry.kind),
          detail = format_detail(entry, idx),
        })
      end

      local chosen, why, detail = rex.ui.pick{
        title = "Open Workspace Session",
        placeholder = "Filter workspaces…",
        items = items,
      }
      if chosen == nil then
        if why == "cancelled" then return end
        error("Workspace picker failed (" .. tostring(why) .. (detail and (": " .. detail) or "") .. ")", 0)
      end

      return M.open(ctx, chosen, nil, opts)
    end,
  }

  rex.action{
    name = "workspace_session_create",
    title = "New Workspace Session",
    description = "Create a new workspace directory (optionally with git init) and open its Rex session.",
    keywords = "workspace new create scratch folder repo session",
    run = function(ctx)
      local entries = M.list(nil, opts)
      local group_set = {}
      local group_items = {}
      for _, e in ipairs(entries) do
        if e.group ~= nil and e.group ~= "" and not group_set[e.group] then
          group_set[e.group] = true
          table.insert(group_items, { id = e.group, title = e.group, icon = "folder" })
        end
      end
      table.sort(group_items, function(a, b) return a.title < b.title end)
      table.insert(group_items, { id = "__path__", title = "Custom path…", subtitle = "Enter a full or ~ path" })

      local group_choice, why, detail = rex.ui.pick{
        title = "New Workspace: Choose Group",
        placeholder = "Select group or custom path…",
        items = group_items,
      }
      if group_choice == nil then
        if why == "cancelled" then return end
        error("Group picker failed (" .. tostring(why) .. (detail and (": " .. detail) or "") .. ")", 0)
      end

      local prompt_title = group_choice == "__path__" and "New Workspace Path" or ("New Workspace Name (" .. group_choice .. ")")
      local prompt_placeholder = group_choice == "__path__" and "~/Projects/my-idea" or "my-idea"
      local name_or_path, input_why, input_detail = rex.ui.input{
        title = prompt_title,
        placeholder = prompt_placeholder,
      }
      if name_or_path == nil then
        if input_why == "cancelled" then return end
        error("Workspace name prompt failed (" .. tostring(input_why) .. (input_detail and (": " .. input_detail) or "") .. ")", 0)
      end

      local git_choice, git_why = rex.ui.pick{
        title = "Initialize git repository?",
        placeholder = "Select workspace kind…",
        items = {
          { id = "default", title = "Plain directory", subtitle = "No git repository (can git init later)", icon = "folder" },
          { id = "git", title = "Git repository", subtitle = "Run git init -b main", icon = "branch" },
        },
      }
      if git_choice == nil then
        if git_why == "cancelled" then return end
        return
      end

      local argv = argv_for("create")
      table.insert(argv, trim(name_or_path))
      if group_choice ~= "__path__" then
        table.insert(argv, WS_FLAGS.create.group)
        table.insert(argv, group_choice)
      end
      if git_choice == "git" then
        table.insert(argv, WS_FLAGS.create.git)
      end

      local created = run_ws_json(argv, opts)
      local ok, res = pcall(M.open, ctx, created.path, nil, opts)
      if not ok then
        error(
          tostring(res)
            .. "\nWorkspace directory was created at: " .. created.path
            .. "\nRetry opening it with: rex do workspace_session_open path=" .. created.path,
          0
        )
      end
      return res
    end,
  }

  rex.action{
    name = "worktree_session_create",
    title = "Create Worktree Session (Path)",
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

  rex.action{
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
          id = entry.path,
          title = entry.name,
          subtitle = tilde_path(entry.path),
          icon = "folder",
          detail = entry.group,
        })
      end

      local repo_dir, why, detail = rex.ui.pick{
        title = "New Worktree: Choose Repository",
        placeholder = "Filter repositories…",
        items = items,
      }
      if repo_dir == nil then
        if why == "cancelled" then return end
        error("Repository picker failed (" .. tostring(why) .. (detail and (": " .. detail) or "") .. ")", 0)
      end

      local repo_name = basename(repo_dir)
      local branch, input_why, input_detail = rex.ui.input{
        title = "New Worktree Branch (" .. repo_name .. ")",
        placeholder = "feat/my-branch",
      }
      if branch == nil then
        if input_why == "cancelled" then return end
        error("Branch prompt failed (" .. tostring(input_why) .. (input_detail and (": " .. input_detail) or "") .. ")", 0)
      end

      return M.create_worktree(ctx, repo_dir, branch, nil, nil, nil, opts)
    end,
  }

  rex.action{
    name = "workspace_session_remove",
    title = "Remove Workspace / Worktree Session",
    description = "Remove a worktree or workspace; keep its terminals open or explicitly close them.",
    keywords = "workspace worktree remove delete cleanup close",
    run = function()
      local entries = M.list(nil, opts)
      local server = server_scope()
      local idx = M.session_index(opts, server)
      local items = {}
      for _, entry in ipairs(entries) do
        if entry.kind == "worktree" or entry.kind == "default" then
          table.insert(items, {
            -- Selection identity is the entry spelling, never the canonical
            -- target: choosing an alias must reach the removal planner as
            -- that alias so it classifies as unlink_alias, not a physical
            -- delete of the real directory. entry.path (canonical) is for
            -- session association/display only.
            id = entry.entry or entry.path,
            title = entry.name,
            subtitle = tilde_path(entry.path),
            icon = icon_for_kind(entry.kind),
            detail = format_detail(entry, idx),
          })
        end
      end
      if #items == 0 then
        error("No removable workspaces or linked worktrees found", 0)
      end

      local chosen, why, detail = rex.ui.pick{
        title = "Remove Workspace",
        placeholder = "Filter workspaces & worktrees…",
        items = items,
      }
      if chosen == nil then
        if why == "cancelled" then return end
        error("Workspace picker failed (" .. tostring(why) .. (detail and (": " .. detail) or "") .. ")", 0)
      end

      local info_argv = argv_for("info")
      table.insert(info_argv, chosen)
      local entry = run_ws_json(info_argv, opts)
      local has_children = entry and type(entry.children) == "table" and #entry.children > 0
      -- Confirm from the same dry-run plan the executor will use; execution
      -- replans fresh, so a changed tree is rechecked rather than forced.
      local preview = run_ws_json(rm_argv(chosen, { recursive = has_children }, true), opts)
      local confirm_items = {
        { id = "cancel", title = "Cancel" },
        { id = "remove", title = "Remove \"" .. entry.name .. "\"",
          subtitle = "Remove files; terminals stay open and are forgotten only",
          icon = icon_for_kind(entry.kind) },
      }
      for i, a in ipairs(preview.actions or {}) do
        local verb = a.kind == "detach_child" and "Detach child"
          or a.kind == "remove_worktree" and "Remove worktree"
          or a.kind == "unlink_alias" and "Unlink alias" or "Remove directory"
        table.insert(confirm_items, { id = "action:" .. i, title = verb, subtitle = a.path })
      end
      if preview.consumes_contents then
        table.insert(confirm_items, {
          id = "note:contents",
          title = "Also removes unregistered directory contents",
          subtitle = chosen,
        })
      end
      local confirm, confirm_why, confirm_detail = rex.ui.pick{
        title = "Remove \"" .. entry.name .. "\"?",
        placeholder = "Review directories, then choose Remove…",
        items = confirm_items,
      }
      if confirm == nil then
        if confirm_why == "cancelled" then return end
        error("Confirmation failed (" .. tostring(confirm_why) .. (confirm_detail and (": " .. confirm_detail) or "") .. ")", 0)
      end
      if confirm ~= "remove" then
        return
      end

      return execute_removal(chosen, { recursive = has_children }, opts, server)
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
    if bindings.remove then
      rex.bind(bindings.remove, "workspace_session_remove")
    end
  end
end

return M
