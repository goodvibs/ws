-- Disposable smoke harness for the Rust ws Rex adapter.
-- Installed by tests/rust_rex_smoke.nu into a sandbox Rex config dir;
-- the real module is linked beside it by `ws rex setup`.
local M = require("ws_rex")

M.setup({})

rex.action{
  name = "smoke_open",
  title = "Smoke: open",
  args = { path = "string" },
  run = function(ctx, args)
    return M.open(ctx, args.path, {}, {})
  end,
}

rex.action{
  name = "smoke_remove",
  title = "Smoke: remove",
  args = { target = "string", close_sessions = "boolean?" },
  run = function(ctx, args)
    return M.remove(args.target, { close_sessions = args.close_sessions == true }, {})
  end,
}
