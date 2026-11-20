// SPDX-License-Identifier: GPL-3.0-or-later

//! Mapping between table rows and model types.

use std::path::PathBuf;
use std::time::Duration;

use jiff::Timestamp;
use rusqlite::Row;
use rusqlite::types::{FromSql, FromSqlError, FromSqlResult, ToSql, ToSqlOutput, ValueRef};
use url::Url;

use crate::model::{
    Enclosure, Episode, EpisodeId, EpisodeInfo, EpisodeState, Season, Show, ShowId, ShowInfo,
};

/// A time as the library keeps it: UTC text of a fixed width, so that
/// SQLite orders and compares it as text in time order.
#[derive(Debug, Clone, Copy)]
pub(super) struct Stamp(pub Timestamp);

impl ToSql for Stamp {
    fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
        Ok(ToSqlOutput::from(
            self.0.strftime("%Y-%m-%dT%H:%M:%S%.9fZ").to_string(),
        ))
    }
}

impl FromSql for Stamp {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        value
            .as_str()?
            .parse::<Timestamp>()
            .map(Stamp)
            .map_err(FromSqlError::other)
    }
}

/// The time in column `index`.
pub(super) fn time(row: &Row<'_>, index: usize) -> rusqlite::Result<Timestamp> {
    Ok(row.get::<_, Stamp>(index)?.0)
}

/// The time in column `index`, if any.
pub(super) fn maybe_time(row: &Row<'_>, index: usize) -> rusqlite::Result<Option<Timestamp>> {
    Ok(row.get::<_, Option<Stamp>>(index)?.map(|stamp| stamp.0))
}

pub(super) const SHOW_COLUMNS: &str =
    "SELECT id, feed_url, title, author, description, link, image_url,
    category, cover_path, subscribed_at, last_refreshed_at FROM shows";

pub(super) fn show_from_row(row: &Row) -> rusqlite::Result<Show> {
    Ok(Show {
        id: ShowId(row.get(0)?),
        feed_url: row.get(1)?,
        info: ShowInfo {
            title: row.get(2)?,
            author: row.get(3)?,
            description: row.get(4)?,
            link: row.get(5)?,
            image_url: row.get(6)?,
            category: row.get(7)?,
        },
        cover_path: row.get::<_, Option<String>>(8)?.map(PathBuf::from),
        subscribed_at: time(row, 9)?,
        last_refreshed_at: maybe_time(row, 10)?,
    })
}

/// Parameters ?1 to ?13 shared by the episode insert and update.
pub(super) fn episode_params(first: i64, info: &EpisodeInfo) -> Vec<Box<dyn rusqlite::ToSql>> {
    let enclosure = info.enclosure.as_ref();
    vec![
        Box::new(first),
        Box::new(info.title.clone()),
        Box::new(info.description.clone()),
        Box::new(info.published.map(Stamp)),
        Box::new(info.duration.map(|d| d.as_secs() as i64)),
        Box::new(enclosure.map(|e| e.url.clone())),
        Box::new(enclosure.and_then(|e| e.mime_type.clone())),
        Box::new(enclosure.and_then(|e| e.length.map(|l| l as i64))),
        Box::new(info.season.as_ref().map(|s| s.number)),
        Box::new(info.season.as_ref().and_then(|s| s.name.clone())),
        Box::new(info.number.map(f64::from)),
        Box::new(info.image_url.clone()),
        Box::new(info.chapters_url.clone()),
    ]
}

pub(super) const EPISODE_COLUMNS: &str =
    "SELECT id, show_id, guid, title, description, published_at,
    duration_secs, enclosure_url, enclosure_type, enclosure_length, season_number, season_name,
    episode_number, image_url, chapters_url, seen, played, played_at, position_secs, favorite,
    download_path, downloaded_at, added_at FROM episodes";

pub(super) fn episode_from_row(row: &Row) -> rusqlite::Result<Episode> {
    let enclosure_url: Option<Url> = row.get(7)?;
    let season_number: Option<u32> = row.get(10)?;
    Ok(Episode {
        id: EpisodeId(row.get(0)?),
        show_id: ShowId(row.get(1)?),
        info: EpisodeInfo {
            guid: row.get(2)?,
            title: row.get(3)?,
            description: row.get(4)?,
            published: maybe_time(row, 5)?,
            // A length of 0 means the feed did not know it (as kept before
            // feeds' zero lengths were read as unknown).
            duration: row
                .get::<_, Option<i64>>(6)?
                .filter(|&s| s > 0)
                .map(|s| Duration::from_secs(s as u64)),
            enclosure: match enclosure_url {
                Some(url) => Some(Enclosure {
                    url,
                    mime_type: row.get(8)?,
                    length: row.get::<_, Option<i64>>(9)?.map(|l| l as u64),
                }),
                None => None,
            },
            season: match season_number {
                Some(number) => Some(Season {
                    number,
                    name: row.get(11)?,
                }),
                None => None,
            },
            number: row.get::<_, Option<f64>>(12)?.map(|n| n as f32),
            image_url: row.get(13)?,
            chapters_url: row.get(14)?,
        },
        state: EpisodeState {
            seen: row.get(15)?,
            played: row.get(16)?,
            played_at: maybe_time(row, 17)?,
            position: Duration::from_secs(row.get::<_, i64>(18)? as u64),
            favorite: row.get(19)?,
            download_path: row.get::<_, Option<String>>(20)?.map(PathBuf::from),
            downloaded_at: maybe_time(row, 21)?,
        },
        added_at: time(row, 22)?,
    })
}

#[cfg(test)]
mod tests {
    use rusqlite::Connection;

    use super::*;

    fn stored(conn: &Connection, time: Timestamp) -> String {
        conn.query_row("SELECT ?1", [Stamp(time)], |row| row.get(0))
            .unwrap()
    }

    #[test]
    fn a_time_comes_back_as_it_went_in() {
        let conn = Connection::open_in_memory().unwrap();
        let time: Timestamp = "2026-11-20T08:00:00.123456789Z".parse().unwrap();
        let back = conn
            .query_row("SELECT ?1", [Stamp(time)], |row| super::time(row, 0))
            .unwrap();
        assert_eq!(back, time);
    }

    #[test]
    fn stored_times_sort_as_text_in_time_order() {
        let conn = Connection::open_in_memory().unwrap();
        let whole: Timestamp = "2026-11-20T08:00:00Z".parse().unwrap();
        let later: Timestamp = "2026-11-20T08:00:00.5Z".parse().unwrap();
        assert_eq!(stored(&conn, whole), "2026-11-20T08:00:00.000000000Z");
        assert!(stored(&conn, whole) < stored(&conn, later));
    }

    #[test]
    fn times_kept_by_earlier_versions_still_read() {
        let conn = Connection::open_in_memory().unwrap();
        let read = |text: &str| {
            conn.query_row("SELECT ?1", [text], |row| super::time(row, 0))
                .unwrap()
        };
        let expected: Timestamp = "2026-11-20T08:00:00.25Z".parse().unwrap();
        assert_eq!(read("2026-11-20 08:00:00.250+00:00"), expected);
    }
}
