// SPDX-License-Identifier: GPL-3.0-or-later

//! SQLite storage. All writes for one feed sync happen in one transaction.

use std::path::Path;
use std::time::Duration;

use jiff::Timestamp;
use rusqlite::{Connection, OptionalExtension, params};
use url::Url;

mod rows;
mod state;
mod sync;
mod views;

pub use self::sync::{Applied, PendingMark, PendingPlay, SyncAccount};

/// What unsubscribing removed that the store does not hold.
#[derive(Debug, Default)]
pub struct DeletedShow {
    pub episodes: Vec<EpisodeId>,
    /// The files of its downloaded episodes.
    pub downloads: Vec<std::path::PathBuf>,
}

use self::rows::{
    EPISODE_COLUMNS, SHOW_COLUMNS, Stamp, episode_from_row, episode_params, show_from_row,
};
use crate::error::StoreError;
use crate::model::{Chapter, Episode, EpisodeId, ParsedEpisode, Show, ShowId, ShowInfo};
use crate::services::feeds::Validators;

/// The schema's changes, in order. A library's `user_version` counts the
/// ones applied.
const MIGRATIONS: [&str; 9] = [
    include_str!("migrations/001_initial.sql"),
    include_str!("migrations/002_show_prefs.sql"),
    include_str!("migrations/003_download_filter.sql"),
    include_str!("migrations/004_sync.sql"),
    include_str!("migrations/005_indexes.sql"),
    include_str!("migrations/006_feed_validators.sql"),
    include_str!("migrations/007_sync_seq.sql"),
    include_str!("migrations/008_sync_sent.sql"),
    include_str!("migrations/009_sync_login.sql"),
];

/// Apply the changes `conn` has not had, each in its own transaction.
fn migrate(conn: &mut Connection) -> Result<(), StoreError> {
    let applied: u32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    let known = MIGRATIONS.len() as u32;
    if applied > known {
        return Err(StoreError::TooNew { applied, known });
    }
    for (number, sql) in (1..).zip(MIGRATIONS).skip(applied as usize) {
        let tx = conn.transaction()?;
        tx.execute_batch(sql)?;
        tx.pragma_update(None, "user_version", number)?;
        tx.commit()?;
    }
    Ok(())
}

/// What a sync changed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SyncStats {
    pub added: usize,
    pub updated: usize,
}

pub struct Store {
    conn: Connection,
}

impl Store {
    pub fn open(path: &Path) -> Result<Self, StoreError> {
        let conn = Connection::open(path)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        // With a write-ahead log, syncing the disk at checkpoints instead of
        // at every commit cannot corrupt the library; a power cut can only
        // lose the last moments' changes. Each commit is then several times
        // cheaper, and the store saves a position every few seconds.
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        Self::init(conn)
    }

    pub fn open_in_memory() -> Result<Self, StoreError> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(mut conn: Connection) -> Result<Self, StoreError> {
        conn.pragma_update(None, "foreign_keys", true)?;
        // The store's statements are few and run often: keep them all
        // compiled.
        conn.set_prepared_statement_cache_capacity(64);
        migrate(&mut conn)?;
        let store = Self { conn };
        // A guard left set by a crash would silence the sync triggers.
        store.set_guard(false)?;
        Ok(store)
    }

    pub fn show_id_for_feed(&self, feed_url: &Url) -> Result<Option<ShowId>, StoreError> {
        Ok(self
            .conn
            .query_row(
                "SELECT id FROM shows WHERE feed_url = ?1",
                [feed_url],
                |row| row.get(0).map(ShowId),
            )
            .optional()?)
    }

    pub fn insert_show(
        &self,
        feed_url: &Url,
        info: &ShowInfo,
        now: Timestamp,
    ) -> Result<ShowId, StoreError> {
        self.conn.execute(
            "INSERT INTO shows (feed_url, title, author, description, link, image_url, category,
                                subscribed_at, last_refreshed_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8)",
            params![
                feed_url,
                info.title,
                info.author,
                info.description,
                info.link,
                info.image_url,
                info.category,
                Stamp(now)
            ],
        )?;
        Ok(ShowId(self.conn.last_insert_rowid()))
    }

    pub fn update_show(
        &self,
        id: ShowId,
        info: &ShowInfo,
        now: Timestamp,
    ) -> Result<(), StoreError> {
        self.conn.execute(
            "UPDATE shows SET title = ?2, author = ?3, description = ?4, link = ?5,
                              image_url = ?6, category = ?7, last_refreshed_at = ?8
             WHERE id = ?1",
            params![
                id.0,
                info.title,
                info.author,
                info.description,
                info.link,
                info.image_url,
                info.category,
                Stamp(now)
            ],
        )?;
        Ok(())
    }

    /// What the server said identifies the copy of the feed last stored.
    pub fn feed_validators(&self, id: ShowId) -> Result<Validators, StoreError> {
        Ok(self
            .conn
            .query_row(
                "SELECT feed_etag, feed_last_modified FROM shows WHERE id = ?1",
                [id.0],
                |row| {
                    Ok(Validators {
                        etag: row.get(0)?,
                        last_modified: row.get(1)?,
                    })
                },
            )
            .optional()?
            .unwrap_or_default())
    }

    /// Remember what identifies the copy of the feed just stored. Call it
    /// only once that copy's episodes are stored: a refresh that sends
    /// these back is told there is nothing new.
    pub fn set_feed_validators(
        &self,
        id: ShowId,
        validators: &Validators,
    ) -> Result<(), StoreError> {
        self.conn.execute(
            "UPDATE shows SET feed_etag = ?2, feed_last_modified = ?3 WHERE id = ?1",
            params![id.0, validators.etag, validators.last_modified],
        )?;
        Ok(())
    }

    /// Forget every feed's validators, so the next refresh reads each
    /// feed in full (Fetch All Feeds Again).
    pub fn forget_feed_validators(&self) -> Result<(), StoreError> {
        self.conn.execute(
            "UPDATE shows SET feed_etag = NULL, feed_last_modified = NULL",
            [],
        )?;
        Ok(())
    }

    /// The show's feed was fetched at `now` and had not changed.
    pub fn mark_refreshed(&self, id: ShowId, now: Timestamp) -> Result<(), StoreError> {
        self.conn.execute(
            "UPDATE shows SET last_refreshed_at = ?2 WHERE id = ?1",
            params![id.0, Stamp(now)],
        )?;
        Ok(())
    }

    pub fn set_cover_path(&self, id: ShowId, path: &Path) -> Result<(), StoreError> {
        self.conn.execute(
            "UPDATE shows SET cover_path = ?2 WHERE id = ?1",
            params![id.0, path.to_string_lossy()],
        )?;
        Ok(())
    }

    pub fn show(&self, id: ShowId) -> Result<Option<Show>, StoreError> {
        Ok(self
            .conn
            .prepare_cached(&format!("{SHOW_COLUMNS} WHERE id = ?1"))?
            .query_row([id.0], show_from_row)
            .optional()?)
    }

    pub fn shows(&self) -> Result<Vec<Show>, StoreError> {
        let mut stmt = self
            .conn
            .prepare_cached(&format!("{SHOW_COLUMNS} ORDER BY title COLLATE NOCASE"))?;
        let shows = stmt
            .query_map([], show_from_row)?
            .collect::<Result<_, _>>()?;
        Ok(shows)
    }

    /// Insert episodes that are new to the show and refresh the metadata of
    /// known ones. The listener's state is never touched. New episodes start
    /// unseen. A length the feed does not give keeps the one stored, which
    /// the player may have found (`learn_duration`).
    pub fn sync_episodes(
        &mut self,
        show_id: ShowId,
        episodes: &[ParsedEpisode],
        now: Timestamp,
    ) -> Result<SyncStats, StoreError> {
        let tx = self.conn.transaction()?;
        let mut stats = SyncStats::default();
        {
            // Compiled once for the feed, not once per episode.
            let mut find =
                tx.prepare_cached("SELECT id FROM episodes WHERE show_id = ?1 AND guid = ?2")?;
            let mut update = tx.prepare_cached(
                "UPDATE episodes SET title = ?2, description = ?3, published_at = ?4,
                     duration_secs = coalesce(?5, duration_secs), enclosure_url = ?6,
                     enclosure_type = ?7,
                     enclosure_length = ?8, season_number = ?9, season_name = ?10,
                     episode_number = ?11, image_url = ?12, chapters_url = ?13
                 WHERE id = ?1 AND (title, description, published_at, duration_secs,
                     enclosure_url, enclosure_type, enclosure_length, season_number,
                     season_name, episode_number, image_url, chapters_url)
                     IS NOT (?2, ?3, ?4, coalesce(?5, duration_secs), ?6, ?7, ?8, ?9, ?10,
                         ?11, ?12, ?13)",
            )?;
            let mut insert = tx.prepare_cached(
                "INSERT INTO episodes (show_id, title, description, published_at,
                     duration_secs, enclosure_url, enclosure_type, enclosure_length,
                     season_number, season_name, episode_number, image_url, chapters_url,
                     guid, added_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
            )?;
            for episode in episodes {
                let info = &episode.info;
                let existing: Option<i64> = find
                    .query_row(params![show_id.0, info.guid], |row| row.get(0))
                    .optional()?;
                let id = match existing {
                    Some(id) => {
                        stats.updated +=
                            update.execute(rusqlite::params_from_iter(episode_params(id, info)))?;
                        id
                    }
                    None => {
                        let mut values = episode_params(show_id.0, info);
                        values.push(Box::new(info.guid.clone()));
                        values.push(Box::new(Stamp(now)));
                        insert.execute(rusqlite::params_from_iter(values))?;
                        stats.added += 1;
                        tx.last_insert_rowid()
                    }
                };
                // A changed feed is read whole: rewrite only the chapters
                // that changed, not every episode's.
                if !episode.chapters.is_empty()
                    && !same_chapters(&read_chapters(&tx, id)?, &episode.chapters)
                {
                    write_chapters(&tx, id, &episode.chapters)?;
                }
            }
        }
        tx.commit()?;
        Ok(stats)
    }

    /// Mark every episode of a show as seen except the newest. Used right
    /// after subscribing, so a new show brings one blue dot, not hundreds.
    pub fn mark_seen_except_newest(&self, show_id: ShowId) -> Result<(), StoreError> {
        self.conn.execute(
            "UPDATE episodes SET seen = 1
             WHERE show_id = ?1 AND id IS NOT (
                 SELECT id FROM episodes WHERE show_id = ?1
                 ORDER BY published_at DESC, id DESC LIMIT 1)",
            [show_id.0],
        )?;
        Ok(())
    }

    pub fn episode(&self, id: EpisodeId) -> Result<Option<Episode>, StoreError> {
        Ok(self
            .conn
            .prepare_cached(&format!("{EPISODE_COLUMNS} WHERE id = ?1"))?
            .query_row([id.0], episode_from_row)
            .optional()?)
    }

    /// Episodes of a show, newest first.
    pub fn episodes(&self, show_id: ShowId) -> Result<Vec<Episode>, StoreError> {
        self.episodes_where("show_id = ?1", [show_id.0])
    }

    /// Episodes of every show matching `condition`, newest first.
    fn episodes_where(
        &self,
        condition: &str,
        params: impl rusqlite::Params,
    ) -> Result<Vec<Episode>, StoreError> {
        let mut stmt = self.conn.prepare_cached(&episodes_sql(condition))?;
        let episodes = stmt
            .query_map(params, episode_from_row)?
            .collect::<Result<_, _>>()?;
        Ok(episodes)
    }

    /// Keep an episode's chapters, fetched from its chapters file, in place
    /// of any it had.
    pub fn replace_chapters(
        &mut self,
        episode_id: EpisodeId,
        chapters: &[Chapter],
    ) -> Result<(), StoreError> {
        let tx = self.conn.transaction()?;
        write_chapters(&tx, episode_id.0, chapters)?;
        tx.commit()?;
        Ok(())
    }

    pub fn chapters(&self, episode_id: EpisodeId) -> Result<Vec<Chapter>, StoreError> {
        read_chapters(&self.conn, episode_id.0)
    }

    /// Episodes whose title or description match every word of `query`, in
    /// no order: each view lists what it finds in its own order, and
    /// ranking every match costs as much again as finding them.
    pub fn search_episodes(&self, query: &str) -> Result<Vec<EpisodeId>, StoreError> {
        self.search_ids(
            "SELECT rowid FROM episodes_fts WHERE episodes_fts MATCH ?1",
            query,
            [],
        )
        .map(|ids| ids.into_iter().map(EpisodeId).collect())
    }

    /// The episodes of one show that match `query`, in no order.
    pub fn search_show_episodes(
        &self,
        show: ShowId,
        query: &str,
    ) -> Result<Vec<EpisodeId>, StoreError> {
        self.search_ids(
            "SELECT f.rowid FROM episodes_fts f JOIN episodes e ON e.id = f.rowid
             WHERE episodes_fts MATCH ?1 AND e.show_id = ?2",
            query,
            [show.0],
        )
        .map(|ids| ids.into_iter().map(EpisodeId).collect())
    }

    /// Shows whose title, author or description match every word of
    /// `query`, best first.
    pub fn search_shows(&self, query: &str) -> Result<Vec<ShowId>, StoreError> {
        self.search_ids(
            "SELECT rowid FROM shows_fts WHERE shows_fts MATCH ?1
             ORDER BY bm25(shows_fts, 10.0, 5.0, 1.0)",
            query,
            [],
        )
        .map(|ids| ids.into_iter().map(ShowId).collect())
    }

    fn search_ids<const N: usize>(
        &self,
        sql: &str,
        query: &str,
        extra: [i64; N],
    ) -> Result<Vec<i64>, StoreError> {
        let Some(query) = fts_query(query) else {
            return Ok(Vec::new());
        };
        let mut stmt = self.conn.prepare_cached(sql)?;
        let mut values: Vec<&dyn rusqlite::ToSql> = vec![&query];
        values.extend(extra.iter().map(|v| v as &dyn rusqlite::ToSql));
        let ids = stmt
            .query_map(values.as_slice(), |row| row.get(0))?
            .collect::<Result<_, _>>()?;
        Ok(ids)
    }
}

/// The query for the episodes matching `condition`, newest first.
fn episodes_sql(condition: &str) -> String {
    format!("{EPISODE_COLUMNS} WHERE {condition} ORDER BY published_at DESC, id DESC")
}

/// Each word of the user's input as a quoted prefix term, so punctuation
/// cannot break the query syntax and every word must match somewhere.
/// `None` when there are no words.
fn fts_query(query: &str) -> Option<String> {
    let terms: Vec<_> = query
        .split_whitespace()
        .map(|word| format!("\"{}\"*", word.replace('"', "\"\"")))
        .collect();
    (!terms.is_empty()).then(|| terms.join(" "))
}

/// An episode's chapters, in order.
fn read_chapters(conn: &Connection, episode_id: i64) -> Result<Vec<Chapter>, StoreError> {
    let mut stmt = conn.prepare_cached(
        "SELECT start_ms, title, url, image_url FROM chapters
         WHERE episode_id = ?1 ORDER BY start_ms",
    )?;
    let chapters = stmt
        .query_map([episode_id], |row| {
            Ok(Chapter {
                start: Duration::from_millis(row.get::<_, i64>(0)? as u64),
                title: row.get(1)?,
                url: row.get(2)?,
                image_url: row.get(3)?,
            })
        })?
        .collect::<Result<_, _>>()?;
    Ok(chapters)
}

/// Whether `stored` is what writing `chapters` would store, which keeps
/// their starts to the millisecond.
fn same_chapters(stored: &[Chapter], chapters: &[Chapter]) -> bool {
    stored.len() == chapters.len()
        && stored.iter().zip(chapters).all(|(stored, chapter)| {
            stored.start.as_millis() == chapter.start.as_millis()
                && stored.title == chapter.title
                && stored.url == chapter.url
                && stored.image_url == chapter.image_url
        })
}

/// Replace an episode's chapters with `chapters`.
fn write_chapters(
    tx: &rusqlite::Transaction<'_>,
    episode_id: i64,
    chapters: &[Chapter],
) -> Result<(), StoreError> {
    tx.prepare_cached("DELETE FROM chapters WHERE episode_id = ?1")?
        .execute([episode_id])?;
    let mut insert = tx.prepare_cached(
        "INSERT OR REPLACE INTO chapters (episode_id, start_ms, title, url, image_url)
         VALUES (?1, ?2, ?3, ?4, ?5)",
    )?;
    for chapter in chapters {
        insert.execute(params![
            episode_id,
            i64::try_from(chapter.start.as_millis()).unwrap_or(i64::MAX),
            chapter.title,
            chapter.url,
            chapter.image_url
        ])?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
