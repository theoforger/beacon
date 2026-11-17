// SPDX-License-Identifier: GPL-3.0-or-later

//! Disk cache for cover art, keyed by the image URL.

use std::fmt::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use sha2::{Digest, Sha256};
use url::Url;

use crate::error::CoverError;
use crate::services::read_body;

/// The largest cover kept: feeds ask for up to 3000 pixels square, which
/// as a PNG can pass ten megabytes.
const COVER_LIMIT: usize = 32 * 1024 * 1024;

/// Numbers the files covers are written to before they take their names.
static WRITES: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone)]
pub struct CoverCache {
    dir: PathBuf,
    http: reqwest::Client,
}

impl CoverCache {
    pub fn new(dir: PathBuf, http: reqwest::Client) -> Self {
        Self { dir, http }
    }

    /// Where the cover for `url` is, or will be, stored.
    pub fn path_for(&self, url: &Url) -> PathBuf {
        let digest = Sha256::digest(url.as_str().as_bytes());
        let name = digest
            .iter()
            .fold(String::with_capacity(64), |mut name, b| {
                let _ = write!(name, "{b:02x}");
                name
            });
        self.dir.join(name)
    }

    /// Return the cached file for `url`, downloading it first if needed.
    pub async fn fetch(&self, url: &Url) -> Result<PathBuf, CoverError> {
        let path = self.path_for(url);
        if tokio::fs::try_exists(&path).await? {
            return Ok(path);
        }

        let response = self.http.get(url.clone()).send().await?;
        let status = response.status();
        if !status.is_success() {
            return Err(CoverError::Status(status.as_u16()));
        }
        let bytes = read_body(response, COVER_LIMIT).await?;

        tokio::fs::create_dir_all(&self.dir).await?;
        // Write to a temporary name first so a crash never leaves half a file
        // at the final path. The name is this write's own: the same cover can be
        // asked for twice at once (by the player and the details pane, or by
        // two feeds that share one), and two writes sharing a file would
        // each rename it away from under the other.
        let write = WRITES.fetch_add(1, Ordering::Relaxed);
        let partial = path.with_extension(format!("{write}.part"));
        let written = async {
            tokio::fs::write(&partial, &bytes).await?;
            tokio::fs::rename(&partial, &path).await
        }
        .await;
        if written.is_err() {
            let _ = tokio::fs::remove_file(&partial).await;
        }
        written?;
        Ok(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(flavor = "multi_thread")]
    async fn a_cover_asked_for_many_times_at_once_arrives_for_all() {
        let server = httpmock::MockServer::start_async().await;
        server
            .mock_async(|when, then| {
                when.path("/cover.png");
                then.status(200).body(vec![7; 256 * 1024]);
            })
            .await;
        let dir = tempfile::tempdir().unwrap();
        let cache = CoverCache::new(dir.path().join("covers"), reqwest::Client::new());
        let url = Url::parse(&server.url("/cover.png")).unwrap();
        let fetches: Vec<_> = (0..16)
            .map(|_| {
                let (cache, url) = (cache.clone(), url.clone());
                tokio::spawn(async move { cache.fetch(&url).await })
            })
            .collect();
        for fetch in fetches {
            let path = fetch.await.unwrap().expect("each fetch has the cover");
            assert_eq!(std::fs::read(path).unwrap().len(), 256 * 1024);
        }
        let left: Vec<_> = std::fs::read_dir(dir.path().join("covers"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(left.len(), 1, "no temporary files are left: {left:?}");
    }

    #[test]
    fn path_is_stable_and_url_specific() {
        let cache = CoverCache::new(PathBuf::from("/cache"), reqwest::Client::new());
        let a = Url::parse("https://example.com/a.png").unwrap();
        let b = Url::parse("https://example.com/b.png").unwrap();
        assert_eq!(cache.path_for(&a), cache.path_for(&a));
        assert_ne!(cache.path_for(&a), cache.path_for(&b));
        assert!(cache.path_for(&a).starts_with("/cache"));
    }
}
