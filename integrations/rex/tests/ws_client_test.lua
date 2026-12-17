-- Stubbed-rex harness for the ws Lua client's structured exec layer.
--
-- Installs a fake `rex` global (scripted exec responses, in-memory
-- session store, minimal JSON codec) and loads the real ws.lua module,
-- then drives its public surface: diagnostic parsing (partial/stale
-- removal), argv assembly, and core lenient-path delegation. No Rex
-- server, no real ws binary.
--
-- Run from the repo root:  lua integrations/rex/tests/ws_client_test.lua
-- (luajit works too). Exit code 0 = all checks passed.

local here = (arg[0]:match("^(.*)/[^/]*$") or ".")
package.path = here .. "/?.lua;" .. package.path

-- Minimal JSON codec standing in for rex.json --------------------------------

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
  return (s:gsub('[%z\1-\31\\"]', function(c)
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
  end))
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
  mappings = {},
  live = {},
  ws_queue = {},
  ws_calls = {},
  helper_ops = {},
  rpc_calls = {},
  rpc_payloads = {},
  reserve_queue = {},
  prepare_queue = {},
  create_queue = {},
  actions = {},
  pick_queue = {},
  pick_history = {},
  helper4_probe_failures = 0,
  helper_payloads = {},
}

local function reset()
  state.mappings = {}
  state.live = {}
  state.ws_queue = {}
  state.ws_calls = {}
  state.helper_ops = {}
  state.rpc_calls = {}
  state.rpc_payloads = {}
  state.reserve_queue = {}
  state.prepare_queue = {}
  state.create_queue = {}
  state.pick_queue = {}
  state.pick_history = {}
  state.helper4_probe_failures = 0
  state.helper_payloads = {}
end

local function ok_json(t)
  return { ok = true, code = 0, stdout = json_encode(t), stderr = "" }
end

local rex = {}

function rex.exec(cmd, opts)
  local bin = cmd[1]
  if bin == "/fake/helper" or bin == "/fake/helper2" or bin == "/fake/helper3"
    or bin == "/fake/helper4" then
    -- Helper protocol: argv {helper, op}, stdin JSON carries server + args.
    -- "/fake/helper2" speaks the coordinated protocol (v3 + capability
    -- markers); prepare_open pops scripted outcomes. "/fake/helper3"
    -- answers probe at protocol 2 with coordinator operations listed
    -- (old dialect: the adapter must fall back to the legacy flow).
    -- "/fake/helper4" fails its first probes, then speaks v3.
    -- (The adapter caches definitive probe results per binary, so the
    -- legacy tests above keep exercising the fallback on "/fake/helper".)
    local op = cmd[2]
    table.insert(state.helper_ops, op)
    local ok_payload, payload = pcall(json_decode, (opts and opts.stdin) or "{}")
    if ok_payload and type(payload) == "table" then
      table.insert(state.helper_payloads, { op = op, payload = payload })
    end
    if bin == "/fake/helper2" and op == "probe" then
      return ok_json({ protocol = 3, status = "ok",
        capabilities = { "revision_bound_prepare", "generation_settlement" },
        operations = { "probe", "prepare_open", "settle_create", "reconcile_claim" } })
    elseif bin == "/fake/helper3" and op == "probe" then
      return ok_json({ protocol = 2, status = "ok",
        operations = { "probe", "prepare_open", "settle_create", "reconcile_claim" } })
    elseif bin == "/fake/helper4" and op == "probe" then
      if state.helper4_probe_failures > 0 then
        state.helper4_probe_failures = state.helper4_probe_failures - 1
        return { ok = false, code = 1, stdout = "", stderr = "flaky probe" }
      end
      return ok_json({ protocol = 3, status = "ok",
        capabilities = { "revision_bound_prepare", "generation_settlement" },
        operations = { "probe", "prepare_open", "settle_create", "reconcile_claim" } })
    elseif (bin == "/fake/helper2" or bin == "/fake/helper4") and op == "prepare_open" then
      local r = table.remove(state.prepare_queue, 1)
      assert(r, "no scripted prepare_open result")
      return ok_json(r)
    elseif (bin == "/fake/helper2" or bin == "/fake/helper4") and op == "settle_create" then
      return ok_json({ status = "ok" })
    elseif (bin == "/fake/helper2" or bin == "/fake/helper4") and op == "reconcile_claim" then
      return ok_json({ status = "ok", released = true, verdict = "rejected" })
    elseif op == "revision" then
      return ok_json({ revision = 1 })
    elseif op == "snapshot" then
      return ok_json({ status = "ok", revision = 1, mappings = state.mappings })
    elseif op == "forget" then
      return ok_json({ forgotten = true })
    elseif op == "record" then
      return ok_json({ status = "ok" })
    elseif op == "token" then
      return ok_json({ token = "tok-new" })
    elseif op == "reserve" then
      local r = table.remove(state.reserve_queue, 1)
      assert(r, "no scripted reserve result")
      return ok_json(r)
    elseif op == "release" then
      return ok_json({ released = true })
    end
    return { ok = false, code = 1, stdout = "", stderr = "unexpected helper op " .. tostring(op) }
  end
  table.insert(state.ws_calls, cmd)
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
    return { sessions = state.live }
  elseif method == "session.attach" or method == "session.destroy" then
    return {}
  elseif method == "session.create" then
    local r = table.remove(state.create_queue, 1)
    assert(r, "no scripted session.create response")
    if r.throw then error(r.throw, 0) end
    if r.err ~= nil then return nil, r.err end
    if r.malformed then return {} end
    return r.result
  end
  return nil, "unexpected rpc " .. method
end

rex.json = { decode = json_decode, encode = json_encode }
rex.action = function(spec) state.actions[spec.name] = spec end
rex.bind = function(_key, _name) end
rex.sleep = function(_seconds) end
rex.layout = { block = function(t) return t end }
rex.ui = {
  -- Scriptable picker: pops state.pick_queue (ids to return);
  -- empty queue means the user cancelled, as before.
  pick = function(req)
    table.insert(state.pick_history, req.items or {})
    local r = table.remove(state.pick_queue, 1)
    if r == nil then return nil, "cancelled" end
    return r
  end,
  input = function() return nil end,
}
rex.client = { queue = function(f) return f end }
rex.setup = function() end

_G.rex = rex

local M = dofile(here .. "/../ws.lua")

local OPTS = { ws_bin = "/fake/ws", store_bin = "/fake/helper" }
local OPTS2 = { ws_bin = "/fake/ws", store_bin = "/fake/helper2" }
local OPTS3 = { ws_bin = "/fake/ws", store_bin = "/fake/helper3" }
local OPTS4 = { ws_bin = "/fake/ws", store_bin = "/fake/helper4" }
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

local function ops_seen(op)
  for _, seen in ipairs(state.helper_ops) do
    if seen == op then
      return true
    end
  end
  return false
end

local function payload_for(op)
  for i = #state.helper_payloads, 1, -1 do
    if state.helper_payloads[i].op == op then
      return state.helper_payloads[i].payload
    end
  end
  return nil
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

local function create_keys()
  local keys = {}
  for _, p in ipairs(state.rpc_payloads) do
    if p.method == "session.create" then
      table.insert(keys, p.args and p.args.idempotency_key)
    end
  end
  return keys
end

-- 1. list: argv assembly and success decode ------------------------------------

reset()
state.ws_queue = {
  { stdout = '[{"name":"ws1","path":"/ws1"},{"name":"ws2","path":"/ws2"}]' },
}
local entries = M.list(nil, OPTS)
check(#entries == 2 and entries[1].name == "ws1", "list decodes ws --json output")
check(argv_eq(state.ws_calls[1], { "/fake/ws", "list", "--json" }), "list argv is assembled with --json last")

-- 2. removal: partial diagnostic drives session cleanup ------------------------

reset()
state.mappings = { { path = "/ws1", session_id = "s1", label = "ws1" } }
state.live = { { session_id = "s1", label = "ws1" } }
state.ws_queue = {
  { stdout = '{"target":"/ws1","actions":[{"kind":"remove_dir","path":"/ws1"}],"consumes_contents":true}' },
  {
    code = 1,
    stderr = '{"code":"partial","message":"removal stopped: boom",'
      .. '"details":{"cause":{"code":"io","message":"boom"},'
      .. '"completed":[{"kind":"remove_dir","path":"/ws1"}],"pending":[]}}',
  },
}
local result = M.remove("/ws1", {}, OPTS)
check(result.partial == true, "partial diag sets result.partial")
check(result.removed == true, "partial diag confirms completed physical effects")
check(result.error == "removal stopped: boom", "partial diag message surfaces as result.error")
check(result.sessions[1].detached == true, "confirmed mapping is forgotten (terminal kept)")
check(ops_seen("forget"), "forget reached the store helper")
check(
  argv_eq(state.ws_calls[1], { "/fake/ws", "rm", "/ws1", "--dry-run", "--json" }),
  "rm preview argv assembled first"
)
check(argv_eq(state.ws_calls[2], { "/fake/ws", "rm", "/ws1", "--json" }), "rm execution argv assembled second")

-- 3. removal: non-partial failure confirms nothing ------------------------------

reset()
state.mappings = { { path = "/ws1", session_id = "s1", label = "ws1" } }
state.live = { { session_id = "s1", label = "ws1" } }
state.ws_queue = {
  { stdout = '{"target":"/ws1","actions":[{"kind":"remove_dir","path":"/ws1"}],"consumes_contents":true}' },
  { code = 1, stderr = '{"code":"stale","message":"manifest changed"}' },
}
result = M.remove("/ws1", {}, OPTS)
check(result.partial == false and result.removed == false, "stale diag confirms no removal")
check(result.error == "manifest changed", "stale diag message surfaces")
check(result.sessions[1].skipped == "path not removed", "unconfirmed mapping is skipped")
check(not ops_seen("forget"), "no session effects on ordinary failure")

-- 4. removal: clean success -------------------------------------------------------

reset()
state.mappings = { { path = "/ws1", session_id = "s1", label = "ws1" } }
state.live = { { session_id = "s1", label = "ws1" } }
state.ws_queue = {
  { stdout = '{"target":"/ws1","actions":[{"kind":"remove_dir","path":"/ws1"}],"consumes_contents":true}' },
  { stdout = '{"removed":true,"path":"/ws1","effects":[{"kind":"remove_dir","path":"/ws1"}]}' },
}
result = M.remove("/ws1", {}, OPTS)
check(result.removed == true and result.partial == false, "clean removal reports removed")
check(result.sessions[1].detached == true, "clean removal forgets the mapping")

-- 5. transport failure raises the client message ---------------------------------

reset()
state.ws_queue = { { transport = "spawn failed" } }
local called, call_err = pcall(M.remove, "/ws1", {}, OPTS)
check(not called and tostring(call_err):find("Could not run /fake/ws: spawn failed", 1, true) ~= nil,
  "transport failure surfaces as a client error")

-- 6. close: lenient path delegation to core ---------------------------------------

reset()
state.mappings = { { path = "/private/ws1", session_id = "s1", label = "ws1" } }
state.live = { { session_id = "s1", label = "ws1" } }
state.ws_queue = { { stdout = "/private/ws1\n" } }
local closed = M.close("/gone/ws1", nil, OPTS, nil, { id = "srv1" })
check(
  argv_eq(state.ws_calls[1], { "/fake/ws", "path", "--lenient", "/gone/ws1" }),
  "close delegates missing-path resolution to core --lenient"
)
check(closed.session_destroyed == true, "close destroys the mapped session at the resolved path")

-- 7. open: confirmed create records the exact ID -------------------------------

reset()
state.ws_queue = { { stdout = "/ws1\n" } }
state.reserve_queue = { { status = "create", token = "tok-1" } }
state.create_queue = {
  { result = { session_id = "s-new", initial_windows = { { window_id = "w1" } } } },
}
local opened_ok, opened = pcall(M.open, nil, "/ws1", {}, OPTS)
check(opened_ok and opened.session_id == "s-new" and opened.existing == false,
  "open creates and returns the confirmed session")
check(rpc_count("session.create") == 1, "confirmed create issues exactly one RPC")
check(create_keys()[1] == "tok-1", "create payload carries the claim token as idempotency_key")
check(ops_seen("record"), "confirmed create records the exact ID")

-- 8. open: definite rejection releases the claim, no replay --------------------

reset()
state.ws_queue = { { stdout = "/ws1\n" } }
state.reserve_queue = { { status = "create", token = "tok-1" } }
state.create_queue = { { err = { code = "conflict" } } }
local rejected_ok = pcall(M.open, nil, "/ws1", {}, OPTS)
check(not rejected_ok, "definite rejection fails the open")
check(ops_seen("release"), "definite rejection releases the claim")
check(rpc_count("session.create") == 1, "definite rejection is never replayed")

-- 9. open: ack lost (first attempt throws), same-key replay confirms ---------

reset()
state.ws_queue = { { stdout = "/ws1\n" } }
state.reserve_queue = { { status = "create", token = "tok-1" } }
state.create_queue = {
  { throw = "connection lost" },
  { result = { session_id = "s-replayed" } },
}
opened_ok, opened = pcall(M.open, nil, "/ws1", {}, OPTS)
check(opened_ok and opened.session_id == "s-replayed", "ack-loss replay returns the created session")
check(rpc_count("session.create") == 2, "ack-loss replays exactly once")
local keys = create_keys()
check(keys[1] == "tok-1" and keys[2] == "tok-1", "replay reuses the same idempotency_key")

-- 10. open: ack lost twice -> recovery, no further replay ---------------------

reset()
state.ws_queue = { { stdout = "/ws1\n" } }
state.reserve_queue = { { status = "create", token = "tok-1" } }
state.create_queue = { { throw = "lost" }, { throw = "lost again" } }
local recover_ok, recover_err = pcall(M.open, nil, "/ws1", {}, OPTS)
check(not recover_ok, "double ack-loss fails the open")
check(tostring(recover_err):find("Unconfirmed session.create", 1, true) ~= nil,
  "double ack-loss reports the unconfirmed create")
check(tostring(recover_err):find("Create token: tok-1", 1, true) ~= nil,
  "recovery output carries the claim token")
check(tostring(recover_err):find("workspace_session_associate", 1, true) ~= nil,
  "recovery output carries the associate step")
check(rpc_count("session.create") == 2, "ack-loss replays at most once")

-- 11. open: malformed success response is never replayed ----------------------

reset()
state.ws_queue = { { stdout = "/ws1\n" } }
state.reserve_queue = { { status = "create", token = "tok-1" } }
state.create_queue = { { malformed = true } }
local malformed_ok = pcall(M.open, nil, "/ws1", {}, OPTS)
check(not malformed_ok, "malformed create response fails the open")
check(rpc_count("session.create") == 1, "malformed response is not replayed")

-- 12. open: wait then create converges ----------------------------------------

reset()
state.ws_queue = { { stdout = "/ws1\n" } }
state.reserve_queue = { { status = "wait" }, { status = "create", token = "tok-2" } }
state.create_queue = { { result = { session_id = "s-wait" } } }
opened_ok, opened = pcall(M.open, nil, "/ws1", {}, OPTS)
check(opened_ok and opened.session_id == "s-wait", "wait loops until the claim can create")
check(rpc_count("session.create") == 1, "wait convergence issues one create")

-- 13. open: uncertain claim -> recovery, no create ----------------------------

reset()
state.ws_queue = { { stdout = "/ws1\n" } }
state.reserve_queue = { { status = "uncertain", token = "tok-u" } }
local uncertain_ok, uncertain_err = pcall(M.open, nil, "/ws1", {}, OPTS)
check(not uncertain_ok, "uncertain claim fails the open")
check(tostring(uncertain_err):find("unknown outcome", 1, true) ~= nil,
  "uncertain claim reports the unknown outcome")
check(tostring(uncertain_err):find("tok-u", 1, true) ~= nil, "uncertain recovery carries the claim token")
check(rpc_count("session.create") == 0, "uncertain claim issues no create")

-- 14. open: retry loops to a create --------------------------------------------

reset()
state.ws_queue = { { stdout = "/ws1\n" } }
state.reserve_queue = { { status = "retry" }, { status = "create", token = "tok-3" } }
state.create_queue = { { result = { session_id = "s-retry" } } }
opened_ok, opened = pcall(M.open, nil, "/ws1", {}, OPTS)
check(opened_ok and opened.session_id == "s-retry", "retry loops back to a fresh claim decision")

-- 15. open: existing mapped session is selected, nothing created ---------------

reset()
state.mappings = { { path = "/ws1", session_id = "s1", label = "ws1" } }
state.live = { { session_id = "s1", label = "ws1" } }
state.ws_queue = { { stdout = "/ws1\n" } }
opened_ok, opened = pcall(M.open, nil, "/ws1", {}, OPTS)
check(opened_ok and opened.existing == true and opened.session_id == "s1",
  "mapped live session is selected")
check(not ops_seen("reserve"), "selecting an existing session never reserves")
check(rpc_count("session.create") == 0, "selecting an existing session creates nothing")

-- 16. coordinator open: prepare authorizes, settle records ------------

reset()
state.ws_queue = { { stdout = "/ws1\n" } }
state.prepare_queue = { { status = "create", token = "tok-c1", generation = 7 } }
state.create_queue = { { result = { session_id = "s-coord" } } }
opened_ok, opened = pcall(M.open, nil, "/ws1", {}, OPTS2)
check(opened_ok and opened.session_id == "s-coord", "coordinator open creates under the prepared claim")
check(ops_seen("probe"), "coordinator availability probed without side effects")
check(ops_seen("prepare_open"), "coordinator prepares the open")
check(payload_for("prepare_open").revision ~= nil, "prepare_open carries the observed revision")
check(ops_seen("settle_create"), "coordinator settles the confirmed creation")
check(payload_for("settle_create").generation == 7, "settle_create carries the prepare generation")
check(not ops_seen("reserve") and not ops_seen("record"),
  "coordinator open never drives reserve/record directly")
check(create_keys()[1] == "tok-c1", "create carries the coordinator claim token as idempotency key")
check(rpc_count("session.create") == 1, "coordinator open issues one create")

-- 17. coordinator open: mapped session selected ------------------------

reset()
state.ws_queue = { { stdout = "/ws1\n" } }
state.prepare_queue = { { status = "mapped", session_id = "s1", label = "ws1" } }
opened_ok, opened = pcall(M.open, nil, "/ws1", {}, OPTS2)
check(opened_ok and opened.existing == true and opened.session_id == "s1",
  "coordinator mapped session is selected")
check(rpc_count("session.create") == 0, "coordinator mapping creates nothing")

-- 18. coordinator open: uncertain claim -> recovery, no create ---------

reset()
state.ws_queue = { { stdout = "/ws1\n" } }
state.prepare_queue = { { status = "uncertain", token = "tok-cu" } }
local coord_uncertain_ok, coord_uncertain_err = pcall(M.open, nil, "/ws1", {}, OPTS2)
check(not coord_uncertain_ok, "coordinator uncertain claim fails the open")
check(tostring(coord_uncertain_err):find("tok-cu", 1, true) ~= nil,
  "coordinator uncertain recovery carries the claim token")
check(rpc_count("session.create") == 0, "coordinator uncertain claim issues no create")

-- 19. coordinator open: conclusive rejection reconciles the claim ------

reset()
state.ws_queue = { { stdout = "/ws1\n" } }
state.prepare_queue = { { status = "create", token = "tok-c2", generation = 7 } }
state.create_queue = { { err = { code = "conflict" } } }
local coord_reject_ok = pcall(M.open, nil, "/ws1", {}, OPTS2)
check(not coord_reject_ok, "coordinator rejection fails the open")
check(ops_seen("reconcile_claim"), "conclusive rejection reconciles via the coordinator")
check(payload_for("reconcile_claim").generation == 7, "reconcile_claim carries the prepare generation")
check(not ops_seen("release"), "coordinator rejection never releases directly")
check(rpc_count("session.create") == 1, "conclusive rejection is never replayed")

-- 20. coordinator open: candidates unattended -> ambiguous -------------

reset()
state.ws_queue = { { stdout = "/ws1\n" } }
state.prepare_queue = { { status = "candidates", candidates = {
  { session_id = "s2", label = "b", path = "/ws1" },
  { session_id = "s1", label = "a", path = "/ws1" },
} } }
opened_ok, opened = pcall(M.open, nil, "/ws1", {}, OPTS2)
check(opened_ok and opened.status == "ambiguous", "coordinator candidates surface as ambiguous unattended")
check(opened.candidates[1].session_id == "s1", "coordinator candidates are sorted by session id")
check(rpc_count("session.create") == 0, "ambiguous candidates create nothing")

-- 21. removal picker: entry-spelling identity + unlink labelling ---------

reset()
M.setup(OPTS)
state.ws_queue = {
  { stdout = '[{"name":"alias","entry":"/g/alias","path":"/real/dir","kind":"default","group":"g"}]' },
  { stdout = '{"name":"alias","entry":"/g/alias","path":"/real/dir","kind":"default","children":[]}' },
  { stdout = '{"target":"/g/alias","actions":[{"kind":"unlink_alias","path":"/g/alias"}],"consumes_contents":false}' },
}
state.pick_queue = { "/g/alias", "cancel" }
local remove_action = state.actions.workspace_session_remove
check(remove_action ~= nil, "remove action registered by setup")
local remove_ok, remove_err = pcall(remove_action.run)
check(remove_ok, "removal picker flow runs: " .. tostring(remove_err))
local first_items = state.pick_history[1]
check(first_items ~= nil and first_items[1] ~= nil and first_items[1].id == "/g/alias",
  "removal picker id is the entry spelling, never the canonical path")
local confirm_items = state.pick_history[2] or {}
local saw_unlink = false
for _, it in ipairs(confirm_items) do
  if it.title == "Unlink alias" then saw_unlink = true end
end
check(saw_unlink, "confirmation labels unlink_alias as Unlink alias")
local info_target = nil
for _, cmd in ipairs(state.ws_calls) do
  for i, a in ipairs(cmd) do
    if a == "info" then info_target = cmd[i + 1] end
  end
end
check(info_target == "/g/alias", "info + preview + execution receive the entry spelling")

-- 22. protocol-2 helper (old coordinator dialect) falls back to legacy ---

reset()
state.ws_queue = { { stdout = "/ws1\n" } }
state.reserve_queue = { { status = "create", token = "tok-l3" } }
state.create_queue = { { result = { session_id = "s-legacy3" } } }
opened_ok, opened = pcall(M.open, nil, "/ws1", {}, OPTS3)
check(opened_ok and opened.session_id == "s-legacy3", "protocol-2 helper opens via the legacy flow")
check(not ops_seen("prepare_open"), "protocol-2 helper never receives prepare_open")
check(ops_seen("reserve") and ops_seen("record"), "protocol-2 helper drives reserve/record")

-- 23. flaky probe is not cached: first open legacy, second coordinated --

reset()
state.helper4_probe_failures = 1
state.ws_queue = { { stdout = "/ws1\n" } }
state.reserve_queue = { { status = "create", token = "tok-f1" } }
state.create_queue = { { result = { session_id = "s-flaky-1" } } }
opened_ok, opened = pcall(M.open, nil, "/ws1", {}, OPTS4)
check(opened_ok and opened.session_id == "s-flaky-1", "failed probe falls back to legacy for this open")
check(ops_seen("reserve") and not ops_seen("prepare_open"), "failed probe does not prepare")

reset()
state.ws_queue = { { stdout = "/ws1\n" } }
state.prepare_queue = { { status = "create", token = "tok-f2", generation = 7 } }
state.create_queue = { { result = { session_id = "s-flaky-2" } } }
opened_ok, opened = pcall(M.open, nil, "/ws1", {}, OPTS4)
check(opened_ok and opened.session_id == "s-flaky-2", "re-probe succeeds and coordinates the next open")
check(ops_seen("prepare_open") and ops_seen("settle_create"), "re-probed helper prepares and settles")

-- 24. coordinator retry re-reads the revision and re-lists ---------------

reset()
state.ws_queue = { { stdout = "/ws1\n" } }
state.prepare_queue = { { status = "retry" }, { status = "create", token = "tok-r", generation = 7 } }
state.create_queue = { { result = { session_id = "s-relist" } } }
opened_ok, opened = pcall(M.open, nil, "/ws1", {}, OPTS2)
check(opened_ok and opened.session_id == "s-relist", "coordinator retry loops to a fresh prepare")
check(rpc_count("session.list") == 2, "retry re-lists sessions against the fresh revision")

if failures > 0 then
  print(failures .. " check(s) failed")
  os.exit(1)
end
print("ws_client_test: ok")
