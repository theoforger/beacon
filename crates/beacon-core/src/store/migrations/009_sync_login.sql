-- SPDX-License-Identifier: GPL-3.0-or-later

-- A number for each login, from a counter that only grows. A sync keeps
-- the number it started under and changes nothing once that login is gone:
-- Log Out (and maybe a new login) while it ran would otherwise have it
-- mark the new account synced, so its first sync never merged, and keep
-- the old account's pushed actions.
ALTER TABLE sync_seq ADD COLUMN logins INTEGER NOT NULL DEFAULT 0;
ALTER TABLE sync_account ADD COLUMN login INTEGER NOT NULL DEFAULT 0;
