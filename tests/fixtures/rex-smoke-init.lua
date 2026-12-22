-- Disposable smoke harness for the stateless ws Rex plugin.
-- Installed by tests/rust_rex_smoke.nu into a sandbox Rex config dir;
-- the real module is symlinked beside it by the supervisor. The smoke
-- exercises the production `session_in_existing_workspace` action directly
-- (no fixture wrapper around M.open), so what runs here is what a
-- user's palette runs.
local M = require("ws_rex")

M.setup {}
