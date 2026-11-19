// SPDX-License-Identifier: GPL-3.0-or-later

//! Downloading episodes, only ever when asked. A download is written to
//! `ID.part` beside where it will end up, and renamed once complete, so a
//! file under its final name is always whole. A download that stops part
//! way (the connection drops, the app closes) leaves its part, and the
//! next download of that episode asks the server for the rest (an HTTP
//! range request). Beside the part, `ID.resume` keeps the file's length and
//! what identified it (its `ETag`, else `Last-Modified`), so the rest is
//! only taken from the same file: a file that changed since (as with ads
//! put in per download) or a range that does not carry on the part starts
//! it over, and a part never becomes the file until it holds all of it.
//! Cancelling deletes the part.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use futures_util::StreamExt;
use reqwest::StatusCode;
use reqwest::header::{
    CONTENT_RANGE, CONTENT_TYPE, ETAG, HeaderMap, IF_RANGE, LAST_MODIFIED, RANGE,
};
use tokio::io::AsyncWriteExt;
use url::Url;

use crate::error::DownloadError;
use crate::model::EpisodeId;

/// How much of a download is gathered before it is written to its file.
const WRITE_BUFFER: usize = 256 * 1024;

/// How far a download got, shared with whoever shows it, and its Cancel.
#[derive(Debug, Default)]
pub struct Progress {
    received: AtomicU64,
    /// 0 while the size is unknown.
    total: AtomicU64,
    cancelled: AtomicBool,
}

impl Progress {
    /// The share received, once the size is known.
    pub fn fraction(&self) -> Option<f64> {
        let total = self.total.load(Ordering::Relaxed);
        (total > 0).then(|| {
            // Bytes as floats: exact enough for a progress bar.
            #[allow(clippy::cast_precision_loss)]
            let share = self.received.load(Ordering::Relaxed) as f64 / total as f64;
            share.min(1.0)
        })
    }

    /// The whole size, once the server has said it.
    pub fn total(&self) -> Option<u64> {
        Some(self.total.load(Ordering::Relaxed)).filter(|total| *total > 0)
    }

    pub fn received(&self) -> u64 {
        self.received.load(Ordering::Relaxed)
    }

    /// Stop the download, deleting what it got.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }
}

/// Fetches episodes into one folder.
#[derive(Debug, Clone)]
pub struct Downloader {
    dir: PathBuf,
    http: reqwest::Client,
}

impl Downloader {
    /// Downloads into `dir`, through `http`, which must not limit how long a
    /// whole request takes (see [`crate::services::download_client`]).
    pub fn new(dir: PathBuf, http: reqwest::Client) -> Self {
        Self { dir, http }
    }

    /// What an unfinished download of `id` may have left: its part, and
    /// the note of where it got to, for resuming.
    pub fn leftovers(&self, id: EpisodeId) -> [PathBuf; 2] {
        [
            self.dir.join(format!("{}.part", id.0)),
            self.dir.join(format!("{}.resume", id.0)),
        ]
    }

    /// Where an unfinished download of `id` is kept.
    fn partial_path(&self, id: EpisodeId) -> PathBuf {
        self.dir.join(format!("{}.part", id.0))
    }

    /// What identifies the file an unfinished download of `id` came from.
    fn resume_path(&self, id: EpisodeId) -> PathBuf {
        self.dir.join(format!("{}.resume", id.0))
    }

    /// Download `url` as episode `id`, resuming a part left from before.
    /// Returns where the whole file is.
    pub async fn fetch(
        &self,
        id: EpisodeId,
        url: &Url,
        progress: &Progress,
    ) -> Result<PathBuf, DownloadError> {
        tokio::fs::create_dir_all(&self.dir).await?;
        let partial = self.partial_path(id);
        let resume = self.resume_path(id);
        let result = self.fetch_into(&partial, &resume, url, progress).await;
        if let Err(DownloadError::Cancelled) = result {
            let _ = tokio::fs::remove_file(&partial).await;
            let _ = tokio::fs::remove_file(&resume).await;
        }
        let content_type = result?;
        let path = self.dir.join(format!(
            "{}.{}",
            id.0,
            extension(url, content_type.as_deref())
        ));
        tokio::fs::rename(&partial, &path).await?;
        let _ = tokio::fs::remove_file(&resume).await;
        Ok(path)
    }

    /// Fill `partial` from `url`, returning the content type. `resume`
    /// records what identifies the file the part holds the start of.
    async fn fetch_into(
        &self,
        partial: &Path,
        resume: &Path,
        url: &Url,
        progress: &Progress,
    ) -> Result<Option<String>, DownloadError> {
        let have = match tokio::fs::metadata(partial).await {
            Ok(meta) => meta.len(),
            Err(_) => 0,
        };
        let saved = match have {
            0 => None,
            _ => tokio::fs::read_to_string(resume)
                .await
                .ok()
                .and_then(|text| Resume::parse(&text)),
        };
        let resumed = match saved {
            Some(saved) => self.fetch_rest(url, have, saved).await?,
            None => None,
        };
        let (response, have, total) = match resumed {
            Some(rest) => rest,
            None => {
                // Start over, from a request for all of it.
                let response = self.http.get(url.clone()).send().await?;
                let status = response.status();
                if !status.is_success() {
                    return Err(DownloadError::Status(status.as_u16()));
                }
                let length = if status == StatusCode::PARTIAL_CONTENT {
                    // Part of the file, unasked: only of use from its start,
                    // and its length is the whole file's.
                    match response
                        .headers()
                        .get(CONTENT_RANGE)
                        .and_then(|v| v.to_str().ok())
                        .and_then(content_range)
                    {
                        Some((0, total)) => total,
                        _ => return Err(DownloadError::Status(status.as_u16())),
                    }
                } else {
                    response.content_length()
                };
                let record = Resume::of(response.headers(), length);
                let total = record.length;
                tokio::fs::write(resume, record.to_string()).await?;
                (response, 0, total)
            }
        };
        let content_type = response
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        if let Some(total) = total {
            progress.total.store(total, Ordering::Relaxed);
        }
        progress.received.store(have, Ordering::Relaxed);

        let carry_on = have > 0;
        let file = tokio::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .append(carry_on)
            .truncate(!carry_on)
            .open(partial)
            .await?;
        // Each write to the file is a trip to a blocking thread: gather
        // the network's small chunks so there are few.
        let mut file = tokio::io::BufWriter::with_capacity(WRITE_BUFFER, file);
        let mut body = response.bytes_stream();
        while let Some(chunk) = body.next().await {
            if progress.is_cancelled() {
                return Err(DownloadError::Cancelled);
            }
            let chunk = chunk?;
            file.write_all(&chunk).await?;
            progress
                .received
                .fetch_add(chunk.len() as u64, Ordering::Relaxed);
        }
        file.flush().await?;
        if progress.is_cancelled() {
            return Err(DownloadError::Cancelled);
        }
        // The part becomes the file only once it holds all of it.
        if total.is_some_and(|total| progress.received() != total) {
            return Err(DownloadError::Io(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "the server sent less or more than the file's length",
            )));
        }
        Ok(content_type)
    }

    /// Ask for the rest of a file `have` bytes of which are in its part,
    /// taken from the copy `saved` identifies. The answer, where it starts
    /// and the whole length when it carries on the part; `None` when the
    /// part is no use and the download starts over.
    async fn fetch_rest(
        &self,
        url: &Url,
        have: u64,
        saved: Resume,
    ) -> Result<Option<(reqwest::Response, u64, Option<u64>)>, DownloadError> {
        let mut request = self
            .http
            .get(url.clone())
            .header(RANGE, format!("bytes={have}-"));
        if let Some(validator) = &saved.validator {
            // The server sends the rest only if the file is still this
            // copy, else all of the new one.
            request = request.header(IF_RANGE, validator);
        }
        let response = request.send().await?;
        let status = response.status();
        if status == StatusCode::RANGE_NOT_SATISFIABLE {
            // The file changed, or the part is all of it but was never
            // renamed.
            return Ok(None);
        }
        if !status.is_success() {
            return Err(DownloadError::Status(status.as_u16()));
        }
        if status != StatusCode::PARTIAL_CONTENT {
            // All of it, again: start over (one more request, as the
            // record of what it is must be written first).
            return Ok(None);
        }
        let range = response
            .headers()
            .get(CONTENT_RANGE)
            .and_then(|v| v.to_str().ok())
            .and_then(content_range);
        Ok(match range {
            Some((start, total))
                if start == have
                    && (total.is_none() || saved.length.is_none() || total == saved.length) =>
            {
                Some((response, have, total.or(saved.length)))
            }
            // A range from elsewhere, or of a file of another length.
            _ => None,
        })
    }
}

/// What identifies the file a part holds the start of, kept beside it as
/// `length=N` and `validator=V` lines.
#[derive(Debug, Default, PartialEq, Eq)]
struct Resume {
    length: Option<u64>,
    /// The `ETag` (if strong) or `Last-Modified`, as sent, for `If-Range`.
    validator: Option<String>,
}

impl Resume {
    /// The record for an answer with `headers` and a body of `length`.
    fn of(headers: &HeaderMap, length: Option<u64>) -> Self {
        let header = |name| {
            headers
                .get(name)
                .and_then(|v: &reqwest::header::HeaderValue| v.to_str().ok())
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(str::to_owned)
        };
        // A weak ETag cannot be sent in If-Range.
        let etag = header(ETAG).filter(|etag| !etag.starts_with("W/"));
        Self {
            length: length.filter(|&l| l > 0),
            validator: etag.or_else(|| header(LAST_MODIFIED)),
        }
    }

    /// A record read back; `None` when it says nothing to check a range
    /// against.
    fn parse(text: &str) -> Option<Self> {
        let mut record = Self::default();
        for line in text.lines() {
            match line.split_once('=') {
                Some(("length", value)) => record.length = value.parse().ok(),
                Some(("validator", value)) if !value.is_empty() => {
                    record.validator = Some(value.to_owned());
                }
                _ => {}
            }
        }
        (record.length.is_some() || record.validator.is_some()).then_some(record)
    }
}

impl std::fmt::Display for Resume {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Some(length) = self.length {
            writeln!(f, "length={length}")?;
        }
        if let Some(validator) = &self.validator {
            writeln!(f, "validator={validator}")?;
        }
        Ok(())
    }
}

/// Where a `Content-Range: bytes START-END/SIZE` answer starts, and the
/// whole size unless it is `*`.
fn content_range(value: &str) -> Option<(u64, Option<u64>)> {
    let (range, size) = value.strip_prefix("bytes ")?.split_once('/')?;
    let start = range.split_once('-')?.0.trim().parse().ok()?;
    let size = match size.trim() {
        "*" => None,
        size => Some(size.parse().ok()?),
    };
    Some((start, size))
}

/// The file's extension: one for its content type, if it is a known audio
/// type, else the address's, if short, else "audio". The type comes first,
/// as many feeds serve audio from addresses such as `play.php`.
fn extension(url: &Url, content_type: Option<&str>) -> String {
    let mime = content_type
        .and_then(|t| t.split(';').next())
        .map(|t| t.trim().to_ascii_lowercase());
    let from_type = match mime.as_deref() {
        Some("audio/mpeg" | "audio/mp3") => Some("mp3"),
        Some("audio/mp4" | "audio/x-m4a" | "audio/aac") => Some("m4a"),
        Some("audio/ogg" | "audio/vorbis") => Some("ogg"),
        Some("audio/opus") => Some("opus"),
        Some("audio/flac" | "audio/x-flac") => Some("flac"),
        Some("audio/wav" | "audio/x-wav") => Some("wav"),
        Some("video/mp4") => Some("mp4"),
        _ => None,
    };
    if let Some(ext) = from_type {
        return ext.to_owned();
    }
    url.path_segments()
        .and_then(|mut segments| segments.next_back())
        .and_then(|name| name.rsplit_once('.'))
        .map(|(_, ext)| ext.to_ascii_lowercase())
        .filter(|ext| {
            (1..=5).contains(&ext.len()) && ext.chars().all(|c| c.is_ascii_alphanumeric())
        })
        .unwrap_or_else(|| "audio".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extensions_come_from_the_address_then_the_type() {
        let url = |s| Url::parse(s).unwrap();
        assert_eq!(
            extension(&url("https://a.example/ep/1.MP3?x=1"), None),
            "mp3"
        );
        assert_eq!(
            extension(&url("https://a.example/ep/1"), Some("audio/x-m4a; q=1")),
            "m4a"
        );
        assert_eq!(
            extension(&url("https://a.example/play.php"), Some("audio/mpeg")),
            "mp3"
        );
        assert_eq!(
            extension(
                &url("https://a.example/1.opus"),
                Some("application/octet-stream")
            ),
            "opus"
        );
        assert_eq!(extension(&url("https://a.example/ep/"), None), "audio");
        assert_eq!(
            extension(&url("https://a.example/ep.with-dash"), Some("audio/ogg")),
            "ogg"
        );
    }

    #[test]
    fn content_ranges_are_read() {
        assert_eq!(content_range("bytes 100-199/200"), Some((100, Some(200))));
        assert_eq!(content_range("bytes 100-199/*"), Some((100, None)));
        assert_eq!(content_range("bytes */200"), None);
        assert_eq!(content_range("items 1-2/3"), None);
    }

    #[test]
    fn a_resume_record_reads_back() {
        let mut headers = HeaderMap::new();
        headers.insert(ETAG, "\"v1\"".parse().unwrap());
        headers.insert(
            LAST_MODIFIED,
            "Tue, 27 Oct 2026 08:00:00 GMT".parse().unwrap(),
        );
        let record = Resume::of(&headers, Some(1000));
        assert_eq!(record.validator.as_deref(), Some("\"v1\""));
        assert_eq!(Resume::parse(&record.to_string()), Some(record));

        // A weak ETag cannot be sent in If-Range: the date is.
        headers.insert(ETAG, "W/\"v1\"".parse().unwrap());
        let record = Resume::of(&headers, None);
        assert_eq!(
            record.validator.as_deref(),
            Some("Tue, 27 Oct 2026 08:00:00 GMT")
        );
        assert_eq!(Resume::parse(&record.to_string()), Some(record));

        // Nothing to check a range against.
        assert_eq!(
            Resume::parse(&Resume::of(&HeaderMap::new(), None).to_string()),
            None
        );
        assert_eq!(Resume::parse("junk"), None);
    }

    #[test]
    fn progress_is_a_share_once_the_size_is_known() {
        let progress = Progress::default();
        assert_eq!(progress.fraction(), None);
        progress.total.store(200, Ordering::Relaxed);
        progress.received.store(50, Ordering::Relaxed);
        assert_eq!(progress.fraction(), Some(0.25));
    }
}
