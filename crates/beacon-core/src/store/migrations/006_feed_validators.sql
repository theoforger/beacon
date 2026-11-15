-- SPDX-License-Identifier: GPL-3.0-or-later

-- What the feed's server said identifies the copy last stored (its `ETag`
-- and `Last-Modified` headers). A refresh sends them back, and a server
-- whose feed has not changed answers 304 with no body, so most refreshes
-- download and parse nothing. A later change to what is read from a feed
-- should clear both columns, so every feed is read again once.
ALTER TABLE shows ADD COLUMN feed_etag TEXT;
ALTER TABLE shows ADD COLUMN feed_last_modified TEXT;
