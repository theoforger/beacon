// SPDX-License-Identifier: GPL-3.0-or-later

pub mod cleanup;
pub mod clock;
pub mod covers;
pub mod downloads;
pub mod feeds;
pub mod itunes;
pub mod library;
pub mod opml;
pub mod storage;

use std::time::Duration;

use url::Url;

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

/// Why an answer's body was not read.
#[derive(Debug)]
pub(crate) enum BodyError {
    Network(reqwest::Error),
    /// It is, or says it is, more than this many bytes.
    TooLarge(usize),
}

impl std::fmt::Display for BodyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Network(err) => err.fmt(f),
            Self::TooLarge(limit) => write!(f, "the answer is larger than {limit} bytes"),
        }
    }
}

/// The whole body of `response`, unless it is more than `limit` bytes.
/// Everything Beacon reads into memory comes through here: a server, or a
/// feed anyone can write, must not be able to fill it, and a compressed
/// answer of a few kilobytes can unpack to gigabytes. The limit counts
/// the bytes as unpacked.
pub(crate) async fn read_body(
    mut response: reqwest::Response,
    limit: usize,
) -> Result<Vec<u8>, BodyError> {
    // `None` for a compressed answer, whose length is not the body's.
    let declared = response
        .content_length()
        .map(|length| usize::try_from(length).unwrap_or(usize::MAX));
    if declared.is_some_and(|length| length > limit) {
        return Err(BodyError::TooLarge(limit));
    }
    let mut body = Vec::with_capacity(declared.unwrap_or(0));
    while let Some(chunk) = response.chunk().await.map_err(BodyError::Network)? {
        if body.len() + chunk.len() > limit {
            return Err(BodyError::TooLarge(limit));
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

/// A web address (`http` or `https`) read from `text`, as a feed, a
/// chapters file or a directory gives one. Anything else is dropped where
/// it is read: these addresses are fetched, handed to the player and
/// opened in the browser, and none of those should be pointed at a local
/// file or a device by a feed.
pub(crate) fn web_url(text: Option<&str>) -> Option<Url> {
    Url::parse(text?.trim()).ok().filter(is_web_url)
}

/// Whether `url` is a web address, the only kind Beacon fetches or plays
/// from a feed.
pub fn is_web_url(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https")
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};

    use super::*;

    /// A server that answers one request with `body` in chunks, giving no
    /// length, as a compressed or generated answer comes.
    fn chunked_server(body: &'static [u8]) -> String {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}/", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0; 1024];
            let _ = stream.read(&mut request);
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n"
            );
            for chunk in body.chunks(100) {
                let _ = write!(stream, "{:x}\r\n", chunk.len());
                let _ = stream.write_all(chunk);
                let _ = stream.write_all(b"\r\n");
            }
            let _ = stream.write_all(b"0\r\n\r\n");
        });
        address
    }

    #[tokio::test]
    async fn a_body_within_the_limit_is_read_whole() {
        let address = chunked_server(&[7; 1000]);
        let response = reqwest::get(address).await.unwrap();
        assert_eq!(read_body(response, 1000).await.unwrap(), vec![7; 1000]);
    }

    #[tokio::test]
    async fn a_body_past_the_limit_is_refused_while_it_arrives() {
        let address = chunked_server(&[7; 1000]);
        let response = reqwest::get(address).await.unwrap();
        assert_eq!(response.content_length(), None, "no length to go by");
        assert!(matches!(
            read_body(response, 999).await,
            Err(BodyError::TooLarge(999))
        ));
    }

    #[tokio::test]
    async fn a_body_that_says_it_is_too_long_is_not_read() {
        let server = httpmock::MockServer::start_async().await;
        server
            .mock_async(|when, then| {
                when.path("/big");
                then.status(200).body(vec![7; 1000]);
            })
            .await;
        let response = reqwest::get(server.url("/big")).await.unwrap();
        assert_eq!(response.content_length(), Some(1000));
        assert!(matches!(
            read_body(response, 999).await,
            Err(BodyError::TooLarge(999))
        ));
    }

    #[test]
    fn only_web_addresses_are_read() {
        assert!(web_url(Some(" https://example.com/a.mp3 ")).is_some());
        assert!(web_url(Some("http://example.com/a.mp3")).is_some());
        for other in [
            "file:///etc/passwd",
            "v4l2:///dev/video0",
            "ftp://example.com/a.mp3",
            "javascript:alert(1)",
            "/relative/a.mp3",
            "",
        ] {
            assert_eq!(web_url(Some(other)), None, "{other}");
        }
        assert_eq!(web_url(None), None);
    }
}
