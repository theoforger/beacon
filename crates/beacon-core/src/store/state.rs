// SPDX-License-Identifier: GPL-3.0-or-later

//! Changes the listener makes: played, seen, favourites, the queue, page
//! preferences and unsubscribing. Marking played or unplayed never touches
//! the queue.

use std::path::{Path, PathBuf};
use std::time::Duration;

use jiff::Timestamp;
use rusqlite::params;

use super::{DeletedShow, Stamp, Store};
use crate::error::StoreError;
use crate::model::{
    DownloadFilter, EpisodeChange, EpisodeFilter, EpisodeId, ShowId, ShowPrefs, SortOrder,
};

impl Store {
    /// Mark one episode played or unplayed. Either starts it from the
    /// beginning again: a played one with a position is one being heard
    /// again (`playback::resume_position`). The seen flag stays as it is,
    /// so the blue dot does not come back.
    pub fn set_played(
        &self,
        id: EpisodeId,
        played: bool,
        now: Timestamp,
    ) -> Result<(), StoreError> {
        if played {
            self.conn.execute(
                "UPDATE episodes SET played = 1, played_at = ?2, position_secs = 0
                 WHERE id = ?1 AND played = 0",
                params![id.0, Stamp(now)],
            )?;
        } else {
            self.conn.execute(
                "UPDATE episodes SET played = 0, played_at = NULL, position_secs = 0 WHERE id = ?1",
                [id.0],
            )?;
        }
        Ok(())
    }

    /// Mark every episode of a show played, each starting over as one
    /// marked played does. Returns how many changed.
    pub fn mark_all_played(&self, show: ShowId, now: Timestamp) -> Result<usize, StoreError> {
        Ok(self.conn.execute(
            "UPDATE episodes SET played = 1, played_at = ?2, position_secs = 0
             WHERE show_id = ?1 AND played = 0",
            params![show.0, Stamp(now)],
        )?)
    }

    /// Mark every episode of a show unplayed, each starting over as one
    /// marked unplayed does. Seen flags stay, so no blue dots come back.
    /// Returns how many changed.
    pub fn mark_all_unplayed(&self, show: ShowId) -> Result<usize, StoreError> {
        Ok(self.conn.execute(
            "UPDATE episodes SET played = 0, played_at = NULL, position_secs = 0
             WHERE show_id = ?1 AND played = 1",
            [show.0],
        )?)
    }

    /// Where playback of an episode got to, saved while it plays and when
    /// it stops. Saved to the second.
    pub fn set_position(&self, id: EpisodeId, position: Duration) -> Result<(), StoreError> {
        self.conn.execute(
            "UPDATE episodes SET position_secs = ?2 WHERE id = ?1",
            params![id.0, i64::try_from(position.as_secs()).unwrap_or(i64::MAX)],
        )?;
        Ok(())
    }

    /// The length the player found, kept for an episode whose feed gives
    /// none, as AntennaPod keeps its player's: rows show it, and sync sends
    /// it as the length. A length the feed gives is left as it is.
    pub fn learn_duration(&self, id: EpisodeId, duration: Duration) -> Result<(), StoreError> {
        self.conn.execute(
            "UPDATE episodes SET duration_secs = ?2
             WHERE id = ?1 AND coalesce(duration_secs, 0) = 0",
            params![id.0, i64::try_from(duration.as_secs()).unwrap_or(i64::MAX)],
        )?;
        Ok(())
    }

    /// An episode played to its end: played, and back to the start for the
    /// next listen. The queue is left alone; moving on is the player's job.
    /// One statement, so the two cannot be half done.
    pub fn finish(&self, id: EpisodeId, now: Timestamp) -> Result<(), StoreError> {
        self.conn.execute(
            "UPDATE episodes SET position_secs = 0, played = 1,
                 played_at = CASE WHEN played = 0 THEN ?2 ELSE played_at END
             WHERE id = ?1",
            params![id.0, Stamp(now)],
        )?;
        Ok(())
    }

    /// Viewing an episode's details clears its blue dot for good.
    pub fn mark_seen(&self, id: EpisodeId) -> Result<(), StoreError> {
        self.conn
            .execute("UPDATE episodes SET seen = 1 WHERE id = ?1", [id.0])?;
        Ok(())
    }

    pub fn set_favorite(&self, id: EpisodeId, favorite: bool) -> Result<(), StoreError> {
        self.conn.execute(
            "UPDATE episodes SET favorite = ?2 WHERE id = ?1",
            params![id.0, favorite],
        )?;
        Ok(())
    }

    /// The manual queue, in play order.
    pub fn queue(&self) -> Result<Vec<EpisodeId>, StoreError> {
        let mut stmt = self
            .conn
            .prepare_cached("SELECT episode_id FROM queue ORDER BY position")?;
        let ids = stmt
            .query_map([], |row| row.get(0).map(EpisodeId))?
            .collect::<Result<_, _>>()?;
        Ok(ids)
    }

    /// Add an episode to the end of the queue. Already queued: no change.
    pub fn enqueue(&self, id: EpisodeId) -> Result<(), StoreError> {
        self.conn.execute(
            "INSERT OR IGNORE INTO queue (episode_id, position)
             VALUES (?1, (SELECT coalesce(max(position), 0) + 1 FROM queue))",
            [id.0],
        )?;
        Ok(())
    }

    /// Put `ids` back at the end of the queue, in order (Undo of Clear
    /// Queue), all at once. Episodes gone since (unsubscribed from) are
    /// left out; those queued already stay where they are.
    pub fn requeue(&self, ids: &[EpisodeId]) -> Result<(), StoreError> {
        let tx = self.conn.unchecked_transaction()?;
        {
            let mut insert = tx.prepare_cached(
                "INSERT OR IGNORE INTO queue (episode_id, position)
                 SELECT ?1, (SELECT coalesce(max(position), 0) + 1 FROM queue)
                 WHERE EXISTS (SELECT 1 FROM episodes WHERE id = ?1)",
            )?;
            for id in ids {
                insert.execute([id.0])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Move a queued episode to `index` in the queue (Move Up, Move Down,
    /// a drag). Not queued: no change.
    pub fn move_queued(&self, id: EpisodeId, index: usize) -> Result<(), StoreError> {
        let order = crate::queue::moved(&self.queue()?, id, index);
        let tx = self.conn.unchecked_transaction()?;
        {
            let mut update =
                tx.prepare_cached("UPDATE queue SET position = ?2 WHERE episode_id = ?1")?;
            for (position, id) in (1_i64..).zip(&order) {
                update.execute(params![id.0, position])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Move Up (`up`) or Move Down: a queued episode swaps places with its
    /// neighbour. First (up), last (down) or not queued: no change.
    pub fn step_queued(&self, id: EpisodeId, up: bool) -> Result<(), StoreError> {
        match crate::queue::step(&self.queue()?, id, up) {
            Some(index) => self.move_queued(id, index),
            None => Ok(()),
        }
    }

    /// A queued episode dragged onto `target`'s row takes its place.
    /// `target` not queued: no change.
    pub fn drop_queued(&self, id: EpisodeId, target: EpisodeId) -> Result<(), StoreError> {
        match crate::queue::drop_index(&self.queue()?, target) {
            Some(index) => self.move_queued(id, index),
            None => Ok(()),
        }
    }

    /// Empty the queue (its Clear).
    pub fn clear_queue(&self) -> Result<(), StoreError> {
        self.conn.execute("DELETE FROM queue", [])?;
        Ok(())
    }

    /// Record an episode's downloaded file, or forget it (`None`).
    pub fn set_download(
        &self,
        id: EpisodeId,
        path: Option<&Path>,
        now: Timestamp,
    ) -> Result<(), StoreError> {
        let path = path.map(|p| p.to_string_lossy().into_owned());
        self.conn
            .prepare_cached(
                "UPDATE episodes SET download_path = ?2,
                     downloaded_at = CASE WHEN ?2 IS NULL THEN NULL ELSE ?3 END
                 WHERE id = ?1",
            )?
            .execute(params![id.0, path, Stamp(now)])?;
        Ok(())
    }

    /// Forget the downloads of `ids`, whose files are gone, in one
    /// transaction.
    pub fn forget_downloads(&self, ids: &[EpisodeId], now: Timestamp) -> Result<(), StoreError> {
        let tx = self.conn.unchecked_transaction()?;
        for &id in ids {
            self.set_download(id, None, now)?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn dequeue(&self, id: EpisodeId) -> Result<(), StoreError> {
        self.conn
            .execute("DELETE FROM queue WHERE episode_id = ?1", [id.0])?;
        Ok(())
    }

    /// Apply `change` to every episode in `ids`, in one transaction.
    /// Queued episodes join the end of the queue in the order given.
    pub fn change_episodes(
        &self,
        ids: &[EpisodeId],
        change: EpisodeChange,
        now: Timestamp,
    ) -> Result<(), StoreError> {
        let tx = self.conn.unchecked_transaction()?;
        for &id in ids {
            match change {
                EpisodeChange::Queued(true) => self.enqueue(id)?,
                EpisodeChange::Queued(false) => self.dequeue(id)?,
                EpisodeChange::Favorite(favorite) => self.set_favorite(id, favorite)?,
                EpisodeChange::Played(played) => self.set_played(id, played, now)?,
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn show_prefs(&self, show: ShowId) -> Result<ShowPrefs, StoreError> {
        let (played, order, downloaded): (String, String, String) = self.conn.query_row(
            "SELECT episode_filter, sort_order, download_filter FROM shows WHERE id = ?1",
            [show.0],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
        Ok(ShowPrefs {
            order: SortOrder::from_key(&order),
            played: EpisodeFilter::from_key(&played),
            downloaded: DownloadFilter::from_key(&downloaded),
        })
    }

    pub fn set_show_prefs(&self, show: ShowId, prefs: ShowPrefs) -> Result<(), StoreError> {
        self.conn.execute(
            "UPDATE shows SET episode_filter = ?2, sort_order = ?3, download_filter = ?4
             WHERE id = ?1",
            params![
                show.0,
                prefs.played.key(),
                prefs.order.key(),
                prefs.downloaded.key()
            ],
        )?;
        Ok(())
    }

    /// Every show's filters and order back to their defaults (Reset
    /// Preferences).
    pub fn reset_show_prefs(&self) -> Result<(), StoreError> {
        let prefs = ShowPrefs::default();
        self.conn.execute(
            "UPDATE shows SET episode_filter = ?1, sort_order = ?2, download_filter = ?3",
            params![
                prefs.played.key(),
                prefs.order.key(),
                prefs.downloaded.key()
            ],
        )?;
        Ok(())
    }

    /// Unsubscribe: the show, its episodes, chapters and queue entries go.
    /// Returns what went that the store does not hold: the episodes, and
    /// the files of those downloaded, for the caller to delete.
    pub fn delete_show(&self, show: ShowId) -> Result<DeletedShow, StoreError> {
        let tx = self.conn.unchecked_transaction()?;
        let mut deleted = DeletedShow::default();
        {
            let mut statement =
                tx.prepare("SELECT id, download_path FROM episodes WHERE show_id = ?1")?;
            let rows = statement.query_map([show.0], |row| {
                Ok((EpisodeId(row.get(0)?), row.get::<_, Option<String>>(1)?))
            })?;
            for row in rows {
                let (id, path) = row?;
                deleted.episodes.push(id);
                deleted.downloads.extend(path.map(PathBuf::from));
            }
        }
        tx.execute("DELETE FROM shows WHERE id = ?1", [show.0])?;
        tx.commit()?;
        Ok(deleted)
    }
}
