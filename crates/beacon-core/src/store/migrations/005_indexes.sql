-- SPDX-License-Identifier: GPL-3.0-or-later

-- The sidebar's counts, the Shows grid's badges, Favorites and Downloaded
-- are read after every change to an episode. Without these, each reads
-- every episode in the library, descriptions and all, to find the few it
-- wants. Each index holds only the episodes its view lists; the conditions
-- are the ones the queries in `store/views.rs` use, word for word, which
-- is what lets SQLite choose them.
CREATE INDEX episodes_new ON episodes (show_id) WHERE seen = 0 AND played = 0;
CREATE INDEX episodes_favorite ON episodes (published_at) WHERE favorite = 1;
CREATE INDEX episodes_downloaded ON episodes (published_at)
    WHERE download_path IS NOT NULL;
