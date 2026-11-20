// SPDX-License-Identifier: GPL-3.0-or-later

//! Queries behind the library views and the sidebar counts.

use std::collections::HashMap;

use jiff::Timestamp;

use super::{Stamp, Store};
use crate::error::StoreError;
use crate::model::{Episode, LibraryCounts, ShowId};

/// The "new" rule from `EpisodeState::is_new`, in SQL.
/// The index `episodes_new` holds exactly these episodes, and is used only
/// for a query that says so in these words; likewise the two below and
/// `episodes_favorite` and `episodes_downloaded` (`005_indexes.sql`).
const IS_NEW: &str = "seen = 0 AND played = 0";
pub(super) const FAVORITE: &str = "favorite = 1";
pub(super) const DOWNLOADED: &str = "download_path IS NOT NULL";

pub(super) fn counts_sql() -> String {
    format!("SELECT count(DISTINCT show_id), count(*) FROM episodes WHERE {IS_NEW}")
}

pub(super) fn new_counts_sql() -> String {
    format!("SELECT show_id, count(*) FROM episodes WHERE {IS_NEW} GROUP BY show_id")
}

impl Store {
    pub fn counts(&self) -> Result<LibraryCounts, StoreError> {
        let (shows_with_new, new_episodes): (u32, u32) =
            self.conn
                .prepare_cached(&counts_sql())?
                .query_row([], |row| Ok((row.get(0)?, row.get(1)?)))?;
        let queue: u32 = self
            .conn
            .query_row("SELECT count(*) FROM queue", [], |row| row.get(0))?;
        Ok(LibraryCounts {
            shows_with_new,
            new_episodes,
            queue,
        })
    }

    /// New episodes per show, for the badges on the Shows grid. Shows
    /// without new episodes are absent.
    pub fn new_counts(&self) -> Result<HashMap<ShowId, u32>, StoreError> {
        let mut stmt = self.conn.prepare_cached(&new_counts_sql())?;
        let counts = stmt
            .query_map([], |row| Ok((ShowId(row.get(0)?), row.get(1)?)))?
            .collect::<Result<_, _>>()?;
        Ok(counts)
    }

    /// Episodes of every show published since `since`, newest first.
    pub fn recent_episodes(&self, since: Timestamp) -> Result<Vec<Episode>, StoreError> {
        self.episodes_where("published_at >= ?1", [Stamp(since)])
    }

    /// The favourite episodes, newest first.
    pub fn favorite_episodes(&self) -> Result<Vec<Episode>, StoreError> {
        self.episodes_where(FAVORITE, [])
    }

    /// The downloaded episodes, newest first.
    pub fn downloaded_episodes(&self) -> Result<Vec<Episode>, StoreError> {
        self.episodes_where(DOWNLOADED, [])
    }
}
