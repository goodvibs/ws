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
}

local function reset()
  state.mappings = {}
  state.live = {}
  state.ws_queue = {}
  state.ws_calls = {}
  state.helper_ops = {}
  state.rpc_calls = {}
end

local function ok_json(t)
  return { ok = true, code = 0, stdout = json_encode(t), stderr = "" }
end

local rex = {}

function rex.exec(cmd, opts)
  local bin = cmd[1]
  if bin == "/fake/helper" then
    -- Helper protocol: argv {helper, op}, stdin JSON carries server + args.
    local op = cmd[2]
    table.insert(state.helper_ops, op)
    if op == "revision" then
      return ok_json({ revision = 1 })
    elseif op == "snapshot" then
      return ok_json({ status = "ok", revision = 1, mappings = state.mappings })
    elseif op == "forget" then
      return ok_json({ forgotten = true })
    elseif op == "record" then
      return ok_json({ status = "ok" })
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

function rex.call(method, _args)
  table.insert(state.rpc_calls, method)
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
  end
  return nil, "unexpected rpc " .. method
end

rex.json = { decode = json_decode, encode = json_encode }
rex.action = function(_spec) end
rex.bind = function(_key, _name) end
rex.sleep = function(_seconds) end
rex.layout = { block = function(t) return t end }
rex.ui = {
  pick = function() return nil, "cancelled" end,
  input = function() return nil end,
}
rex.client = { queue = function(f) return f end }
rex.setup = function() end

_G.rex = rex

local M = dofile(here .. "/../ws.lua")

local OPTS = { ws_bin = "/fake/ws", store_bin = "/fake/helper" }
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

if failures > 0 then
  print(failures .. " check(s) failed")
  os.exit(1)
end
print("ws_client_test: ok")
