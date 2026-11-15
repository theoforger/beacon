// SPDX-License-Identifier: GPL-3.0-or-later

pub mod cleanup;
pub mod clock;
pub mod covers;
pub mod downloads;
pub mod feeds;
pub mod itunes;
pub mod library;
pub mod opml;

use std::time::Duration;

/// User agent for every request Beacon makes.
pub const USER_AGENT: &str = concat!(
    "Beacon/",
    env!("CARGO_PKG_VERSION"),
    " (+https://github.com/theoforger/Beacon)"
);

fn client_builder() -> reqwest::ClientBuilder {
    reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .connect_timeout(Duration::from_secs(15))
}

/// One HTTP client shared by the feed and cover services.
pub fn http_client() -> reqwest::Client {
    client_builder()
        .timeout(Duration::from_secs(60))
        .build()
        .expect("the client configuration is static and valid")
}

/// A client for episode downloads: like [`http_client`], but with no limit
/// on how long a whole request takes, since an episode can take many
/// minutes; it gives up when the server stops sending instead.
pub fn download_client() -> reqwest::Client {
    client_builder()
        // Audio is compressed already, and a compressed answer would hide
        // its length and break resuming a part by byte range.
        .gzip(false)
        .read_timeout(Duration::from_secs(60))
        .build()
        .expect("the client configuration is static and valid")
}
