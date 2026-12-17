-- Disposable smoke harness for the stateless ws Rex adapter.
-- Installed by tests/rust_rex_smoke.nu into a sandbox Rex config dir;
-- the real module is linked beside it by `ws rex setup`. The smoke
-- exercises the production `workspace_session_open` action directly
-- (no fixture wrapper around M.open), so what runs here is what a
-- user's palette runs.
local M = require("ws_rex")

M.setup({})
