-- Stubbed-rex harness for the ws Lua client's stateless plugin.
--
-- Installs a fake `rex` global (scripted exec responses, scripted
-- session.create outcomes, minimal JSON codec; no helper/store fake —
-- the plugin is stateless) and loads the real ws.lua module, then
-- drives its public surface: diagnostic parsing, argv assembly, and
-- always-create open semantics (duplicates accepted, no retries).
-- No Rex server, no real ws binary.
--
-- Run from the repo root:  lua integrations/rex/tests/ws_client_test.lua
-- (luajit works too). Exit code 0 = all checks passed.

local here = (arg[0]:match("^(.*)/[^/]*$") or ".")
package.path = here .. "/?.lua;" .. package.path

-- Minimal JSON codec standing in for rex.json --------------------------------

-- Optional: `utf8` only exists in Lua 5.3+ (absent under LuaJIT);
-- bind it locally via rawget so the lua51-based Selene std stays
-- honest without a fake global declaration.
-- selene: allow(global_usage)
local utf8 = rawget(_G, "utf8")

local function json_decode(text)
  local i, n = 1, #text
  local parse_value
  local function fail(msg)
    error(msg .. " at byte " .. i, 0)
  end
  local function skip_ws()
    while i <= n and text:sub(i, i):match("%s") do
      i = i + 1
    end
  end
  local function parse_string()
    i = i + 1 -- opening quote
    local out = {}
    while true do
      local c = text:sub(i, i)
      if c == "" then
        fail("unterminated string")
      elseif c == '"' then
        i = i + 1
        return table.concat(out)
      elseif c == "\\" then
        local e = text:sub(i + 1, i + 1)
        if e == "n" then
          table.insert(out, "\n")
        elseif e == "t" then
          table.insert(out, "\t")
        elseif e == "r" then
          table.insert(out, "\r")
        elseif e == "u" then
          local hex = text:sub(i + 2, i + 5)
          local cp = tonumber(hex, 16) or 63
          if utf8 and utf8.char then
            table.insert(out, utf8.char(cp))
          else
            table.insert(out, "?")
          end
          i = i + 4
        else
          table.insert(out, e)
        end
        i = i + 2
      else
        table.insert(out, c)
        i = i + 1
      end
    end
  end
  local function parse_number()
    local start = i
    while i <= n and text:sub(i, i):match("[%d%.%-%+eE]") do
      i = i + 1
    end
    local v = tonumber(text:sub(start, i - 1))
    if v == nil then
      fail("invalid number")
    end
    return v
  end
  parse_value = function()
    skip_ws()
    local c = text:sub(i, i)
    if c == '"' then
      return parse_string()
    elseif c == "{" then
      i = i + 1
      local obj = {}
      skip_ws()
      if text:sub(i, i) == "}" then
        i = i + 1
        return obj
      end
      while true do
        skip_ws()
        local key = parse_string()
        skip_ws()
        if text:sub(i, i) ~= ":" then
          fail("expected ':'")
        end
        i = i + 1
        obj[key] = parse_value()
        skip_ws()
        local sep = text:sub(i, i)
        if sep == "}" then
          i = i + 1
          return obj
        elseif sep ~= "," then
          fail("expected ',' or '}'")
        end
        i = i + 1
      end
    elseif c == "[" then
      i = i + 1
      local arr = {}
      skip_ws()
      if text:sub(i, i) == "]" then
        i = i + 1
        return arr
      end
      while true do
        table.insert(arr, parse_value())
        skip_ws()
        local sep = text:sub(i, i)
        if sep == "]" then
          i = i + 1
          return arr
        elseif sep ~= "," then
          fail("expected ',' or ']'")
        end
        i = i + 1
      end
    elseif text:sub(i, i + 3) == "true" then
      i = i + 4
      return true
    elseif text:sub(i, i + 4) == "false" then
      i = i + 5
      return false
    elseif text:sub(i, i + 3) == "null" then
      i = i + 4
      return nil
    else
      return parse_number()
    end
  end
  local ok, value = pcall(function()
    local v = parse_value()
    skip_ws()
    if i <= n then
      fail("trailing data")
    end
    return v
  end)
  if not ok then
    return nil, value
  end
  return value
end

local function json_escape(s)
  return (
    s:gsub('[%z\1-\31\\"]', function(c)
      if c == '"' then
        return '\\"'
      elseif c == "\\" then
        return "\\\\"
      elseif c == "\n" then
        return "\\n"
      elseif c == "\r" then
        return "\\r"
      elseif c == "\t" then
        return "\\t"
      end
      return string.format("\\u%04x", c:byte())
    end)
  )
end

local function json_encode(v)
  local tv = type(v)
  if tv == "string" then
    return '"' .. json_escape(v) .. '"'
  elseif tv == "number" or tv == "boolean" then
    return tostring(v)
  elseif tv == "table" then
    if #v > 0 then
      local parts = {}
      for idx, item in ipairs(v) do
        parts[idx] = json_encode(item)
      end
      return "[" .. table.concat(parts, ",") .. "]"
    end
    local parts = {}
    for k, item in pairs(v) do
      table.insert(parts, '"' .. json_escape(tostring(k)) .. '":' .. json_encode(item))
    end
    return "{" .. table.concat(parts, ",") .. "}"
  end
  return "null"
end

-- Fake rex global --------------------------------------------------------------

local state = {
  ws_queue = {},
  ws_calls = {},
  exec_envs = {},
  rpc_calls = {},
  rpc_payloads = {},
  create_queue = {},
  create_auto = 0,
  actions = {},
  binds = {},
  pick_queue = {},
  pick_history = {},
  queue_calls = {},
  queue_throws = false,
  queue_err = nil,
  inputs = {},
}

local function reset()
  state.ws_queue = {}
  state.ws_calls = {}
  state.exec_envs = {}
  state.rpc_calls = {}
  state.rpc_payloads = {}
  state.create_queue = {}
  state.create_auto = 0
  state.actions = {}
  state.binds = {}
  state.pick_queue = {}
  state.pick_history = {}
  state.queue_calls = {}
  state.queue_throws = false
  state.queue_err = nil
  state.inputs = {}
end

local rex = {}

function rex.exec(cmd, opts)
  if cmd[1] == "/bin/sleep" then
    return { ok = true, code = 0, stdout = "", stderr = "" }
  end
  table.insert(state.ws_calls, cmd)
  table.insert(state.exec_envs, opts and opts.env or {})
  local r = table.remove(state.ws_queue, 1)
  assert(r, "no scripted ws response for: " .. table.concat(cmd, " "))
  if r.transport then
    return nil, r.transport
  end
  return {
    ok = (r.code or 0) == 0,
    code = r.code or 0,
    stdout = r.stdout or "",
    stderr = r.stderr or "",
  }
end

function rex.call(method, args)
  table.insert(state.rpc_calls, method)
  table.insert(state.rpc_payloads, { method = method, args = args })
  if method == "server.status" then
    return {
      instance_id = "srv1",
      host_id = "host1",
      listeners = { { primary = true, transport = "unix", endpoint = "/tmp/rex.sock" } },
    }
  elseif method == "session.list" then
    return { sessions = {} }
  elseif method == "session.attach" or method == "session.destroy" then
    return {}
  elseif method == "session.create" then
    local r = table.remove(state.create_queue, 1)
    if r == nil then
      state.create_auto = state.create_auto + 1
      return {
        session_id = "s-auto-" .. state.create_auto,
        initial_windows = { { window_id = "w-auto-" .. state.create_auto } },
      }
    end
    if r.throw then
      error(r.throw, 0)
    end
    if r.err ~= nil then
      return nil, r.err
    end
    if r.malformed then
      return {}
    end
    return r.result
  end
  return nil, "unexpected rpc " .. method
end

rex.json = { decode = json_decode, encode = json_encode }
rex.action = function(spec)
  state.actions[spec.name] = spec
end
rex.bind = function(_key, name)
  table.insert(state.binds, name)
end
rex.sleep = function(_seconds) end
rex.layout = {
  block = function(t)
    return t
  end,
}
rex.ui = {
  pick = function(req)
    table.insert(state.pick_history, req.items or {})
    local r = table.remove(state.pick_queue, 1)
    if r == nil then
      return nil, "cancelled"
    end
    return r
  end,
  input = function(req)
    table.insert(state.inputs, req)
    local r = table.remove(state.pick_queue, 1)
    if r == nil then
      return nil, "cancelled"
    end
    return r
  end,
}
rex.client = {
  queue = function(method, args)
    table.insert(state.queue_calls, { method = method, args = args })
    if state.queue_throws then
      error("queue unavailable", 0)
    end
    if state.queue_err then
      return nil, state.queue_err
    end
    return true
  end,
}
rex.setup = function() end

-- selene: allow(global_usage)
_G.rex = rex

local M = dofile(here .. "/../ws.lua")

local OPTS = { ws_bin = "/fake/ws" }
local failures = 0

local function check(cond, label)
  if cond then
    print("ok - " .. label)
  else
    failures = failures + 1
    print("FAIL - " .. label)
  end
end

local function argv_eq(got, want)
  if #got ~= #want then
    return false
  end
  for idx, v in ipairs(want) do
    if got[idx] ~= v then
      return false
    end
  end
  return true
end

local function rpc_count(method)
  local n = 0
  for _, m in ipairs(state.rpc_calls) do
    if m == method then
      n = n + 1
    end
  end
  return n
end

local function create_payloads()
  local out = {}
  for _, p in ipairs(state.rpc_payloads) do
    if p.method == "session.create" then
      table.insert(out, p.args)
    end
  end
  return out
end

local function contains(text, needle)
  return tostring(text):find(needle, 1, true) ~= nil
end

-- 1. list: argv assembly and success decode ------------------------------------

reset()
state.ws_queue = {
  { stdout = '[{"name":"ws1","path":"/ws1"},{"name":"ws2","path":"/ws2"}]' },
}
local entries = M.list(nil, OPTS)
check(#entries == 2 and entries[1].name == "ws1", "list decodes ws --json output")
check(argv_eq(state.ws_calls[1], { "/fake/ws", "list", "--json" }), "list argv is assembled with --json last")

reset()
state.ws_queue = { { stdout = "[]" } }
M.list({ group = "work", kind = "repo" }, OPTS)
check(
  argv_eq(state.ws_calls[1], { "/fake/ws", "list", "work", "--kind", "repo", "--json" }),
  "list group is positional, kind stays a flag"
)

-- 2. diag decode: JSON error from ws surfaces its message, nothing created ----

reset()
state.ws_queue = {
  { code = 1, stderr = '{"code":"not_found","message":"workspace not found"}' },
}
local diag_ok, diag_err = pcall(M.open, nil, "/gone", {}, OPTS)
check(not diag_ok and contains(diag_err, "workspace not found"), "ws JSON diagnostic message surfaces")
check(rpc_count("session.create") == 0, "path failure creates nothing")

-- 3. transport failure raises the client message ------------------------------

reset()
state.ws_queue = { { transport = "spawn failed" } }
local called, call_err = pcall(M.open, nil, "/ws1", {}, OPTS)
check(
  not called and contains(call_err, "Could not run /fake/ws: spawn failed"),
  "transport failure surfaces as a client error"
)

-- 4. double open: distinct sessions, unique keys, no listing, no helper -------

reset()
state.ws_queue = { { stdout = "/ws1\n" }, { stdout = "/ws1\n" } }
local first = M.open(nil, "/ws1", {}, OPTS)
local second = M.open(nil, "/ws1", {}, OPTS)
check(
  first.session_id == "s-auto-1" and second.session_id == "s-auto-2",
  "two opens of the same workspace create distinct sessions"
)
check(first.path == "/ws1", "open result carries the canonical path")
check(rpc_count("session.create") == 2, "exactly one create RPC per open")
check(rpc_count("session.list") == 0, "open never lists sessions (no reuse lookup)")
check(rpc_count("server.status") == 0, "open needs no server scope")
local payloads = create_payloads()
local k1, k2 = payloads[1].idempotency_key, payloads[2].idempotency_key
check(
  type(k1) == "string" and k1 ~= "" and type(k2) == "string" and k2 ~= "" and k1 ~= k2,
  "each create carries a distinct idempotency_key"
)
check(not contains(k1, "/ws1") and not contains(k2, "/ws1"), "idempotency keys are never derived from the path")
check(payloads[1].label == "ws1", "create label defaults to the workspace basename")
local all_fake_ws = true
for _, cmd in ipairs(state.ws_calls) do
  if cmd[1] ~= "/fake/ws" then
    all_fake_ws = false
  end
end
check(all_fake_ws and #state.ws_calls == 2, "only the ws binary is executed (no helper)")
local env_path = state.exec_envs[1].PATH or ""
check(
  env_path:sub(1, 6) == "/fake:" and not contains(env_path, "helper"),
  "exec PATH puts the ws dir first and no helper dir"
)

-- 5. layout contract: ctx fields, default payload ----------------------------

reset()
state.ws_queue = { { stdout = "/ws1\n" }, { stdout = "/ws1\n" } }
local seen_ctx = {}
local layout_opts = {
  ws_bin = "/fake/ws",
  layout = function(ctx)
    table.insert(seen_ctx, ctx)
    return { ctx.helpers.shell_window("Shell", ctx.path) }
  end,
}
M.open(nil, "/ws1", {}, layout_opts)
M.open(nil, "/ws1", {}, layout_opts)
check(seen_ctx[1].path == "/ws1" and seen_ctx[1].name == "ws1", "layout ctx carries canonical path and name")
check(
  type(seen_ctx[1].helpers.terminal_block) == "function" and type(seen_ctx[1].helpers.agent_argv) == "function",
  "layout ctx exposes helpers"
)
local payload = create_payloads()[1]
local win = payload.initial_windows[1]
check(
  win.layout.flavor == "com.superlogical.terminal.shell" and win.layout.options.cwd == "/ws1",
  "default-style window targets the workspace cwd"
)

-- 6. unknown open options are rejected everywhere, creating nothing ----------

reset()
local sid_ok, sid_err = pcall(M.open, nil, "/ws1", { session_id = "s1" }, OPTS)
check(not sid_ok and contains(sid_err, "unknown option: session_id"), "M.open rejects unknown open options")
check(
  #state.ws_calls == 0 and rpc_count("session.create") == 0,
  "unknown-option rejection happens before any ws call or RPC"
)

reset()
M.setup(OPTS)
local open_action = state.actions.workspace_session_open
check(open_action ~= nil, "open action registered by setup")
local act_ok, act_err = pcall(open_action.run, nil, { path = "/ws1", session_id = "s1" })
check(not act_ok and contains(act_err, "unknown option: session_id"), "registered open action rejects unknown options")
check(rpc_count("session.create") == 0, "action unknown-option rejection creates nothing")

-- 7. definite rejection: fails once, never replayed ---------------------------

reset()
state.ws_queue = { { stdout = "/ws1\n" } }
state.create_queue = { { err = { code = "conflict", message = "session conflict" } } }
local rej_ok, rej_err = pcall(M.open, nil, "/ws1", {}, OPTS)
check(not rej_ok and contains(rej_err, "conflict"), "definite rejection surfaces the server error")
check(rpc_count("session.create") == 1, "definite rejection is never replayed")

-- 8. ack lost (throw): uncertain outcome, no replay ---------------------------

reset()
state.ws_queue = { { stdout = "/ws1\n" } }
state.create_queue = { { throw = "connection lost" } }
local unc_ok, unc_err = pcall(M.open, nil, "/ws1", {}, OPTS)
check(not unc_ok and contains(unc_err, "may have been created"), "ack loss reports the create may have succeeded")
check(contains(unc_err, "rex ls --short=false"), "ack-loss guidance points at rex ls")
check(contains(unc_err, "/ws1"), "ack-loss guidance names the workspace")
check(rpc_count("session.create") == 1, "ack loss is never replayed")

-- 9. malformed / ID-less success: uncertain outcome, no replay ----------------

reset()
state.ws_queue = { { stdout = "/ws1\n" } }
state.create_queue = { { malformed = true } }
local mal_ok, mal_err = pcall(M.open, nil, "/ws1", {}, OPTS)
check(not mal_ok and contains(mal_err, "may have been created"), "malformed response is treated as uncertain")
check(rpc_count("session.create") == 1, "malformed response is not replayed")

reset()
state.ws_queue = { { stdout = "/ws1\n" } }
state.create_queue = { { result = { initial_windows = {} } } }
local noid_ok, noid_err = pcall(M.open, nil, "/ws1", {}, OPTS)
check(not noid_ok and contains(noid_err, "may have been created"), "ID-less response is treated as uncertain")
check(rpc_count("session.create") == 1, "ID-less response is not replayed")

-- 10. selection: interactive queues select; failure surfaces the new ID -------

reset()
state.ws_queue = { { stdout = "/ws1\n" } }
local palette_ctx = { origin = "palette", client_id = "c1" }
local sel_opened = M.open(palette_ctx, "/ws1", {}, OPTS)
check(sel_opened.session_id == "s-auto-1", "interactive open returns the created session")
check(
  #state.queue_calls == 1 and state.queue_calls[1].args.session_id == "s-auto-1",
  "interactive open queues session.select for the new session"
)

reset()
state.ws_queue = { { stdout = "/ws1\n" } }
state.queue_throws = true
local self_ok, self_err = pcall(M.open, palette_ctx, "/ws1", {}, OPTS)
check(
  not self_ok and contains(self_err, "s-auto-1"),
  "selection failure reports the created session ID (no blind re-create)"
)
check(rpc_count("session.create") == 1, "selection failure does not create again")

reset()
state.ws_queue = { { stdout = "/ws1\n" } }
state.queue_err = "queue boom"
local qerr_ok, qerr_err = pcall(M.open, palette_ctx, "/ws1", {}, OPTS)
check(
  not qerr_ok and contains(qerr_err, "s-auto-1") and contains(qerr_err, "queue boom"),
  "queue err-return surfaces the created session ID"
)
check(rpc_count("session.create") == 1, "queue err-return does not create again")

reset()
state.ws_queue = { { stdout = "/ws1\n" } }
state.create_queue = { { result = { session_id = "s-win", initial_windows = { 4 } } } }
local win_opened = M.open(nil, "/ws1", {}, OPTS)
check(win_opened.session_id == "s-win", "malformed window metadata does not lose the confirmed session ID")

reset()
state.ws_queue = { { stdout = "/ws1\n" } }
local unattended = M.open(nil, "/ws1", {}, OPTS)
check(
  unattended.session_id == "s-auto-1" and #state.queue_calls == 0,
  "unattended open creates without queueing a select"
)

-- 11. create_worktree: argv, success, outcome-specific failure guidance -------

reset()
state.ws_queue = {
  { stdout = '{"path":"/wt1","name":"api--feat-x","group":"g","kind":"worktree"}' },
}
local wt = M.create_worktree(nil, "g:api", "feat/x", nil, nil, nil, OPTS)
check(wt.session_id == "s-auto-1" and wt.path == "/wt1", "create_worktree opens the new worktree")
check(
  argv_eq(state.ws_calls[1], { "/fake/ws", "worktree", "add", "feat/x", "--repo", "g:api", "--json" }),
  "worktree add argv assembled with --json last"
)

reset()
state.ws_queue = {
  { stdout = '{"path":"/wt1","name":"api--feat-x","group":"g","kind":"worktree"}' },
}
local exploding_layout_opts = {
  ws_bin = "/fake/ws",
  layout = function()
    error("layout exploded", 0)
  end,
}
local pre_ok, pre_err = pcall(M.create_worktree, nil, "g:api", "feat/x", nil, nil, nil, exploding_layout_opts)
check(not pre_ok and contains(pre_err, "layout exploded"), "pre-RPC failure surfaces the layout diagnostic")
check(contains(pre_err, "Worktree was created at: /wt1"), "pre-RPC failure reports the created worktree")
check(
  contains(pre_err, "rex do workspace_session_open path=g:api--feat-x"),
  "pre-RPC failure recommends reopening the worktree by qualified target"
)

reset()
state.ws_queue = {
  { stdout = '{"path":"/wt1","name":"api--feat-x","group":"g","kind":"worktree"}' },
}
state.create_queue = { { throw = "connection lost" } }
local uwt_ok, uwt_err = pcall(M.create_worktree, nil, "g:api", "feat/x", nil, nil, nil, OPTS)
check(
  not uwt_ok and contains(uwt_err, "may have been created"),
  "uncertain create in worktree flow warns a session may exist"
)
check(contains(uwt_err, "Worktree was created at: /wt1"), "uncertain failure still reports the created worktree")
check(not contains(uwt_err, "retry with:"), "uncertain failure does not unconditionally recommend reopening")
check(rpc_count("session.create") == 1, "uncertain worktree open creates at most once")

reset()
state.ws_queue = {
  { stdout = '{"path":"/wt1","name":"api--feat-x","group":"g","kind":"worktree"}' },
}
state.create_queue = { { err = { code = "conflict", message = "session conflict" } } }
local rej_wt_ok, rej_wt_err = pcall(M.create_worktree, nil, "g:api", "feat/x", nil, nil, nil, OPTS)
check(not rej_wt_ok and contains(rej_wt_err, "retry with:"), "rejected worktree open recommends retrying")
check(
  contains(rej_wt_err, "rex do workspace_session_open path=g:api--feat-x"),
  "rejected retry guidance carries the qualified target"
)

reset()
state.ws_queue = {
  { stdout = '{"path":"/wt1","name":"api--feat-x","kind":"worktree"}' },
  { stdout = "/wt1\n" },
}
local probe_wt = M.create_worktree(nil, "g:api", "feat/x", nil, nil, nil, OPTS)
check(probe_wt.session_id == "s-auto-1", "group-less created record probes resolvability and opens")
check(
  argv_eq(state.ws_calls[2], { "/fake/ws", "path", "g:api--feat-x" }),
  "fallback probes ws path for the derived target"
)

reset()
state.ws_queue = {
  { stdout = '{"path":"/wt1","name":"api--feat-x","kind":"worktree"}' },
  { code = 1, stderr = "error: workspace not found: pins:api--feat-x" },
}
local pins_wt = M.create_worktree(nil, "pins:api", "feat/x", nil, nil, nil, OPTS)
check(pins_wt.session_id == "s-auto-1", "explicit-repo sibling opens by path when the derived target does not resolve")
check(
  argv_eq(state.ws_calls[2], { "/fake/ws", "path", "pins:api--feat-x" }),
  "explicit-repo fallback probes before falling back to path"
)

-- 12. picker: creates on pick, detail without session indicators, cancel ------

reset()
M.setup(OPTS)
state.ws_queue = {
  { stdout = '[{"name":"ws1","path":"/ws1","kind":"repo","group":"g","children":[{"name":"c"}]}]' },
  { stdout = "/ws1\n" },
}
state.pick_queue = { "g:ws1" }
local picker_action = state.actions.workspace_session_picker
check(picker_action ~= nil, "picker action registered by setup")
local picked = picker_action.run(nil)
check(picked.session_id == "s-auto-1", "picker pick creates a fresh session")
local items = state.pick_history[1]
check(items ~= nil and #items == 1 and items[1].id == "g:ws1", "picker item id is the qualified target")
check(items ~= nil and contains(items[1].detail, "repo"), "picker detail describes the entry kind")
check(not contains(items[1].detail, "session"), "picker detail carries no session mapping indicator")

reset()
M.setup(OPTS)
state.ws_queue = {
  { stdout = '[{"name":"ws1","path":"/ws1","kind":"default"}]' },
}
local cancelled = state.actions.workspace_session_picker.run(nil)
check(cancelled == nil and rpc_count("session.create") == 0, "picker cancel creates nothing")

reset()
M.setup(OPTS)
state.ws_queue = { { stdout = "[]" } }
local empty_ok, empty_err = pcall(state.actions.workspace_session_picker.run, nil)
check(not empty_ok and contains(empty_err, "No workspaces found"), "empty picker shows discovery guidance")

-- 13. agent validation, before any ws/RPC traffic ----------------------------

reset()
local agent_ok, agent_err = pcall(M.open, nil, "/ws1", { agent = { mode = "bogus" } }, OPTS)
check(not agent_ok and contains(agent_err, "invalid agent_mode"), "invalid agent_mode is rejected")
check(#state.ws_calls == 0 and rpc_count("session.create") == 0, "agent validation precedes all traffic")

reset()
local no_layout_ok, no_layout_err = pcall(M.open, nil, "/ws1", { agent = { model = "m1" } }, OPTS)
check(
  not no_layout_ok and contains(no_layout_err, "require a custom layout"),
  "agent flags without a custom layout are rejected"
)

-- 14. bare-name fallback: no opts.ws_bin, no $WS_BIN -> "ws" on PATH,
--     and exec_env deduplicates PATH without prepending a directory
--     for a non-absolute binary. os.getenv is stubbed for WS_BIN/PATH
--     so the case is deterministic whatever the host env holds
--     (duplicate/empty PATH entries, WS_BIN set/empty/whitespace).
reset()
local real_getenv = os.getenv
rawset(os, "getenv", function(key)
  if key == "WS_BIN" then
    return nil
  elseif key == "PATH" then
    return "/usr/bin:/bin:/usr/bin:"
  end
  return real_getenv(key)
end)
state.ws_queue = { { stdout = "/ws1\n" } }
local bare_ok, bare_result = pcall(M.open, nil, "/ws1", {}, {})
rawset(os, "getenv", real_getenv)
check(bare_ok, "bare fallback opens")
if bare_ok then
  check(bare_result.session_id == "s-auto-1", "bare fallback returns the session")
end
check(state.ws_calls[1] ~= nil and state.ws_calls[1][1] == "ws", "bare fallback argv[1] is ws")
check(
  state.exec_envs[1] ~= nil and state.exec_envs[1].PATH == "/usr/bin:/bin",
  "bare fallback PATH is deduplicated with no prepend"
)

-- 15. create session: groups come from `ws complete groups` (not from
--     existing entries), and creation argv is the qualified group:name.
reset()
M.setup(OPTS)
state.ws_queue = {
  { stdout = "personal\nwork\n" },
  {
    stdout = '{"name":"my-idea","path":"/personal/my-idea","kind":"default","group":"personal","children":[]}',
  },
  { stdout = "/personal/my-idea\n" },
}
state.pick_queue = { "personal", "my-idea", "git" }
local create_action = state.actions.workspace_session_create
check(create_action ~= nil, "create action registered by setup")
local create_result = create_action.run(nil)
check(create_result.session_id == "s-auto-1", "create session opens after creation")
check(
  argv_eq(state.ws_calls[1], { "/fake/ws", "complete", "groups" }),
  "create session lists configured groups via complete groups"
)
check(
  argv_eq(state.ws_calls[2], { "/fake/ws", "create", "personal:my-idea", "--git", "--json" }),
  "create session argv is group:name with git flag"
)
local group_picker_items = state.pick_history[1]
check(
  group_picker_items ~= nil
    and #group_picker_items == 2
    and group_picker_items[1].id == "personal"
    and group_picker_items[2].id == "work",
  "create session group picker offers configured groups only"
)

reset()
M.setup(OPTS)
state.ws_queue = { { stdout = "" } }
local no_groups_ok, no_groups_err = pcall(state.actions.workspace_session_create.run, nil)
check(
  not no_groups_ok and contains(no_groups_err, "No ws groups configured"),
  "create session with no configured groups fails with guidance"
)
check(rpc_count("session.create") == 0, "no-groups create session creates nothing")

-- 19. move_workspace: qualified argv passthrough, empty rejected locally ------

reset()
state.ws_queue = {
  { stdout = '{"name":"api","path":"/personal/task/api","group":"personal","source":"/work/api"}' },
}
local moved = M.move_workspace("work:api", "personal:task/api", OPTS)
check(
  argv_eq(state.ws_calls[1], { "/fake/ws", "mv", "work:api", "personal:task/api", "--json" }),
  "mv argv is source then dest qualified targets with --json last"
)
check(
  moved ~= nil and moved.path == "/personal/task/api" and moved.source == "/work/api",
  "move_workspace returns the decoded moved workspace"
)

reset()
local mv_ok, mv_err = pcall(M.move_workspace, "", "personal:task/api", OPTS)
check(not mv_ok and contains(mv_err, "source and a destination"), "move_workspace rejects an empty source before exec")
check(#state.ws_calls == 0, "rejected mv executes nothing")

reset()
M.setup(OPTS)
state.ws_queue = { { stdout = '{"name":"api","path":"/personal/api"}' } }
local action_moved = state.actions.workspace_move.run(nil, { source = "work:api", dest = "personal:api" })
check(action_moved ~= nil and action_moved.path == "/personal/api", "workspace_move action delegates to move_workspace")
check(
  argv_eq(state.ws_calls[1], { "/fake/ws", "mv", "work:api", "personal:api", "--json" }),
  "workspace_move action argv is source then dest"
)

if failures > 0 then
  print(failures .. " check(s) failed")
  os.exit(1)
end
print("ws_client_test: ok")
