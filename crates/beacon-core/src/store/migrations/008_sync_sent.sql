-- SPDX-License-Identifier: GPL-3.0-or-later

-- The episode actions Beacon pushed, kept until a `since` has passed their
-- time. The next sync fetches them back (its `since` is from before the
-- push), and an echo must change nothing: an episode marked unplayed after
-- the push, or a position moved on, would otherwise be undone. `timestamp`
-- is the action's date as sent (Unix seconds); `position` is -1 for unset.
CREATE TABLE sync_sent (
    podcast TEXT NOT NULL,
    episode TEXT NOT NULL,
    timestamp INTEGER NOT NULL,
    position INTEGER NOT NULL,
    PRIMARY KEY (podcast, episode, timestamp, position)
);
