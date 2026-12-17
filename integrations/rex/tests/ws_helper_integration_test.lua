-- Cross-language integration harness: the real ws.lua adapter against the
-- real ws-rex-helper process, with only the Rex host itself stubbed.
--
-- Unlike ws_client_test.lua (which fakes the helper protocol in-process),
-- this script forwards every store call to the actual helper binary over
-- real JSON stdin/stdout with a temporary SQLite registry. It drives the
-- public open flow end to end: coordinator probe, revision-bound
-- prepare_open, session.create (including ack-loss replay with the same
-- idempotency key and a committed-but-unacked creation), generation-bound
-- settle_create, and selection of the existing mapping on a second open.
--
-- Usage: lua ws_helper_integration_test.lua <helper-bin> <state-home> <home> [ws.lua]
-- Run via the ws-rex Rust integration test, or manually from the repo root
-- after `cargo build -p ws-rex`.

local helper = assert(arg[1], "usage: ws_helper_integration_test.lua <helper> <state> <home> [ws.lua]")
local state_home = assert(arg[2], "state home argument required")
local home = assert(arg[3], "home argument required")
local here = (arg[0]:match("^(.*)/[^/]*$") or ".")
local ws_lua = arg[4] or (here .. "/../ws.lua")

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
    i = i + 1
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
          local cp = tonumber(text:sub(i + 2, i + 5), 16) or 63
          if cp < 128 then
            table.insert(out, string.char(cp))
          elseif utf8 and utf8.char then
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
    elseif next(v) == nil then
      -- Empty tables in requests are the live-session list; encode as [].
      return "[]"
    end
    local parts = {}
    for k, item in pairs(v) do
      parts[#parts + 1] = '"' .. json_escape(tostring(k)) .. '":' .. json_encode(item)
    end
    return "{" .. table.concat(parts, ",") .. "}"
  end
  return "null"
end

-- Real helper process plumbing -------------------------------------------------

local function shell_quote(s)
  return "'" .. tostring(s):gsub("'", "'\\''") .. "'"
end

local function read_all(path)
  local f = io.open(path, "r")
  if not f then
    return ""
  end
  local s = f:read("*a") or ""
  f:close()
  return s
end

local function write_all(path, s)
  local f = assert(io.open(path, "w"))
  f:write(s or "")
  f:close()
end

local stdin_path = home .. "/helper-stdin.json"
local stdout_path = home .. "/helper-stdout.json"
local stderr_path = home .. "/helper-stderr.txt"
local code_path = home .. "/helper-code.txt"

local function run_helper(op, stdin_text)
  write_all(stdin_path, stdin_text or "")
  local cmd = string.format(
    "XDG_STATE_HOME=%s HOME=%s %s %s <%s >%s 2>%s; printf %%s \"$?\" >%s",
    shell_quote(state_home),
    shell_quote(home),
    shell_quote(helper),
    shell_quote(op),
    shell_quote(stdin_path),
    shell_quote(stdout_path),
    shell_quote(stderr_path),
    shell_quote(code_path)
  )
  os.execute(cmd)
  local code = tonumber(read_all(code_path)) or 1
  return { ok = code == 0, code = code, stdout = read_all(stdout_path), stderr = read_all(stderr_path) }
end

-- Controlled Rex host ------------------------------------------------------------

local scenario = {
  server_id = "srv-real-1",
  next_session = "s-real-1",
  fail_first_create = false,
  commit_first_create = false,
}

local live = {}
local create_keys = {}
-- Server-side idempotency dedup: key -> committed session_id.
local created_by_key = {}
-- Every helper operation invoked across all scenarios, cumulative:
-- the final checks assert the coordinator path (probe/prepare_open/
-- settle_create) drove the opens, not the legacy reserve/record ops.
local helper_ops = {}

local function ops_seen(op)
  for _, seen in ipairs(helper_ops) do
    if seen == op then return true end
  end
  return false
end

local function reset_scenario(server_id, next_session, fail_first, commit_first)
  scenario.server_id = server_id
  scenario.next_session = next_session
  scenario.fail_first_create = fail_first
  scenario.commit_first_create = commit_first or false
  live = {}
  create_keys = {}
  created_by_key = {}
end

local rex = {}

function rex.exec(cmd, call_opts)
  if cmd[1] == helper then
    table.insert(helper_ops, cmd[2])
    return run_helper(cmd[2], call_opts and call_opts.stdin)
  end
  if cmd[1] == "/fake/ws" then
    -- workspace_path: ws path --lenient <target>; echo the target back.
    return { ok = true, code = 0, stdout = tostring(cmd[#cmd]) .. "\n", stderr = "" }
  end
  return { ok = false, code = 1, stdout = "", stderr = "unexpected exec: " .. tostring(cmd[1]) }
end

function rex.call(method, args)
  if method == "server.status" then
    return {
      instance_id = scenario.server_id,
      host_id = "host1",
      listeners = { { primary = true, transport = "unix", endpoint = "/tmp/rex.sock" } },
    }
  elseif method == "session.list" then
    return { sessions = live }
  elseif method == "session.attach" or method == "session.destroy" or method == "session.select" then
    return {}
  elseif method == "session.create" then
    table.insert(create_keys, args.idempotency_key)
    if scenario.fail_first_create and #create_keys == 1 then
      error("connection lost", 0)
    end
    if scenario.commit_first_create and #create_keys == 1 then
      -- The server committed the creation but the ack was lost:
      -- record the dedup entry, then fail the call.
      created_by_key[args.idempotency_key] = scenario.next_session
      table.insert(live, { session_id = scenario.next_session, label = "ws" })
      error("ack lost after commit", 0)
    end
    if created_by_key[args.idempotency_key] ~= nil then
      -- Idempotent replay: return the earlier creation, create nothing.
      return { session_id = created_by_key[args.idempotency_key],
        initial_windows = { { window_id = "w1" } } }
    end
    created_by_key[args.idempotency_key] = scenario.next_session
    table.insert(live, { session_id = scenario.next_session, label = "ws" })
    return { session_id = scenario.next_session, initial_windows = { { window_id = "w1" } } }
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

local M = dofile(ws_lua)
local OPTS = { ws_bin = "/fake/ws", store_bin = helper }

local failures = 0
local function check(cond, label)
  if cond then
    print("ok - " .. label)
  else
    failures = failures + 1
    print("FAIL - " .. label)
  end
end

-- Scenario 1: create against the real registry, then select the mapping. -------

reset_scenario("srv-real-1", "s-real-1", false)
local ok1, opened1 = pcall(M.open, nil, "/ws1", {}, OPTS)
check(ok1 and opened1.session_id == "s-real-1" and opened1.existing == false,
  "real helper: first open creates through prepare/create/settle")
check(#create_keys == 1 and create_keys[1] ~= nil and create_keys[1] ~= "",
  "real helper: create carries a registry-issued idempotency token")

local ok2, opened2 = pcall(M.open, nil, "/ws1", {}, OPTS)
check(ok2 and opened2.existing == true and opened2.session_id == "s-real-1",
  "real helper: second open selects the recorded mapping")
check(#create_keys == 1, "real helper: selecting the mapping creates nothing")

-- Scenario 2: ack lost on first create; same outer scope replays once. ---------

reset_scenario("srv-real-2", "s-real-2", true)
local ok3, opened3 = pcall(M.open, nil, "/ws2", {}, OPTS)
check(ok3 and opened3.session_id == "s-real-2" and opened3.existing == false,
  "real helper: ack-loss replay confirms the creation")
check(#create_keys == 2 and create_keys[1] == create_keys[2] and create_keys[1] ~= nil,
  "real helper: replay reuses the same registry token")

local ok4, opened4 = pcall(M.open, nil, "/ws2", {}, OPTS)
check(ok4 and opened4.existing == true and opened4.session_id == "s-real-2",
  "real helper: replayed creation is recorded and selectable")
check(#create_keys == 2, "real helper: no further creates after replay settles")

-- Scenario 3: server committed the create but the ack was lost; the
-- same-key replay returns the committed session (idempotent dedup),
-- which then settles and selects like any confirmed creation. -------

reset_scenario("srv-real-3", "s-real-3", false, true)
local ok5, opened5 = pcall(M.open, nil, "/ws3", {}, OPTS)
check(ok5 and opened5.session_id == "s-real-3" and opened5.existing == false,
  "real helper: committed-but-unacked create settles via idempotent replay")
check(#create_keys == 2 and create_keys[1] == create_keys[2] and create_keys[1] ~= nil,
  "real helper: replay reuses the committed creation key")
check(#live == 1, "real helper: committed creation exists exactly once")

local ok6, opened6 = pcall(M.open, nil, "/ws3", {}, OPTS)
check(ok6 and opened6.existing == true and opened6.session_id == "s-real-3",
  "real helper: settled committed creation is selectable")
check(#create_keys == 2, "real helper: no further creates after committed settlement")

-- The probe succeeded against the real helper, so every open above
-- ran through the Rust coordinator rather than the legacy fallback.
check(ops_seen("probe"), "real helper: coordinator probed")
check(ops_seen("prepare_open"), "real helper: opens prepared by the coordinator")
check(ops_seen("settle_create"), "real helper: creations settled by the coordinator")
check(not ops_seen("reserve") and not ops_seen("record"),
  "real helper: legacy reserve/record never drove an open")

if failures > 0 then
  print(failures .. " check(s) failed")
  os.exit(1)
end
print("ws_helper_integration_test: ok")
