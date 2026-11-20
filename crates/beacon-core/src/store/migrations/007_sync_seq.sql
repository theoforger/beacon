-- SPDX-License-Identifier: GPL-3.0-or-later

-- A counter that only grows, for the pending changes' `seq`. Migration 004
-- numbered each change one past the highest pending one, so once a sync
-- had dropped the highest (a newer play from the server replaces it), the
-- next change reused a number at or below the sync's mark and was cleared
-- without being sent. One row; each column is the last number given out.
CREATE TABLE sync_seq (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    shows INTEGER NOT NULL,
    episodes INTEGER NOT NULL
);
INSERT INTO sync_seq (id, shows, episodes) VALUES (
    1,
    (SELECT coalesce(max(seq), 0) FROM sync_shows),
    (SELECT coalesce(max(seq), 0) FROM sync_episodes)
);

DROP TRIGGER sync_show_added;
DROP TRIGGER sync_show_removed;
DROP TRIGGER sync_episode_played;

CREATE TRIGGER sync_show_added AFTER INSERT ON shows
WHEN EXISTS (SELECT 1 FROM sync_account WHERE active)
    AND NOT (SELECT applying FROM sync_guard)
BEGIN
    UPDATE sync_seq SET shows = shows + 1;
    INSERT OR REPLACE INTO sync_shows (feed_url, action, seq)
    VALUES (new.feed_url, 'add', (SELECT shows FROM sync_seq));
END;

CREATE TRIGGER sync_show_removed AFTER DELETE ON shows
WHEN EXISTS (SELECT 1 FROM sync_account WHERE active)
    AND NOT (SELECT applying FROM sync_guard)
BEGIN
    UPDATE sync_seq SET shows = shows + 1;
    INSERT OR REPLACE INTO sync_shows (feed_url, action, seq)
    VALUES (old.feed_url, 'remove', (SELECT shows FROM sync_seq));
END;

-- As in migration 004, numbered from the counter. A length of 0 (some
-- feeds give one) counts as unknown, like none.
CREATE TRIGGER sync_episode_played AFTER UPDATE OF position_secs, played ON episodes
WHEN (old.position_secs IS NOT new.position_secs OR old.played IS NOT new.played)
    AND NOT (old.played AND NOT new.played)
    AND new.enclosure_url IS NOT NULL
    AND EXISTS (SELECT 1 FROM sync_account WHERE active)
    AND NOT (SELECT applying FROM sync_guard)
BEGIN
    UPDATE sync_seq SET episodes = episodes + 1;
    INSERT INTO sync_episodes
        (feed_url, guid, episode_url, started, position, total, changed_at, seq)
    SELECT shows.feed_url, new.guid, new.enclosure_url, old.position_secs,
        CASE WHEN new.played
            THEN coalesce(nullif(new.duration_secs, 0), max(new.position_secs, old.position_secs))
            ELSE new.position_secs END,
        coalesce(nullif(new.duration_secs, 0), max(new.position_secs, old.position_secs)),
        CAST(strftime('%s', 'now') AS INTEGER),
        (SELECT episodes FROM sync_seq)
    FROM shows WHERE shows.id = new.show_id
    ON CONFLICT (feed_url, guid) DO UPDATE SET
        episode_url = excluded.episode_url,
        position = CASE WHEN new.played
            THEN max(excluded.total, CASE WHEN nullif(new.duration_secs, 0) IS NULL
                THEN sync_episodes.total ELSE 0 END)
            ELSE excluded.position END,
        total = max(excluded.total, CASE WHEN nullif(new.duration_secs, 0) IS NULL
            THEN sync_episodes.total ELSE 0 END),
        changed_at = excluded.changed_at,
        seq = excluded.seq;
END;
