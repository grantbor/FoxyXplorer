//! Manual update checking through published stable GitHub releases.
//! The module deliberately does not download or install anything.

use std::time::Duration;

pub const PROJECT_URL: &str = "https://github.com/grantbor/FoxyXplorer";
pub const MANUAL_URL: &str = "https://github.com/grantbor/FoxyXplorer/blob/main/docs/user-guide.md";
pub const LATEST_URL: &str = "https://github.com/grantbor/FoxyXplorer/releases/latest";
pub const RELEASES_URL: &str = "https://github.com/grantbor/FoxyXplorer/releases";
const MAX_RELEASE_BODY: usize = 1024 * 1024;
const LATEST_RELEASE_API: &str =
    "https://api.github.com/repos/grantbor/FoxyXplorer/releases/latest";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    NotChecked,
    Checking,
    UpToDate,
    Available(String),
    NoReleases,
    Failed,
}

/// Fetch the latest stable published release tag; 404 means no published release.
/// A Git tag without an associated GitHub Release is not visible to this API.
pub async fn fetch_latest_release(local_version: &str) -> Result<Option<String>, ()> {
    let client = reqwest::Client::builder()
        .https_only(true)
        .timeout(Duration::from_secs(10))
        .user_agent(format!(
            "FoxyXplorer/{} (+https://github.com/grantbor/FoxyXplorer)",
            local_version
        ))
        .build()
        .map_err(|_| ())?;

    let response = client
        .get(LATEST_RELEASE_API)
        .header(reqwest::header::ACCEPT, "application/vnd.github+json")
        .send()
        .await
        .map_err(|_| ())?;

    if response.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    if response.status() != reqwest::StatusCode::OK { return Err(()); }
    let body = read_release_body(response).await?;
    let release: serde_json::Value = serde_json::from_slice(&body).map_err(|_| ())?;
    published_tag(&release)
}

fn published_tag(release: &serde_json::Value) -> Result<Option<String>, ()> {
    if release["draft"] == true || release["prerelease"] == true { return Ok(None); }
    let tag = release
        .get("tag_name")
        .and_then(|tag| tag.as_str())
        .filter(|tag| !tag.is_empty() && tag.len() <= 96
            && tag.bytes().all(|c| c.is_ascii_alphanumeric() || b".-+_".contains(&c)))
        .ok_or(())?;
    Ok(Some(tag.to_owned()))
}

// A release description is untrusted network input. Bound both advertised
// lengths and chunked responses, before extending the buffer.
async fn read_release_body(mut response: reqwest::Response) -> Result<Vec<u8>, ()> {
    if response.content_length().is_some_and(|len| len > MAX_RELEASE_BODY as u64) {
        return Err(());
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| ())? {
        if chunk.len() > MAX_RELEASE_BODY - body.len() { return Err(()); }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

/// Compare numeric version components, not version strings: 0.3.0 > 0.2.9.
/// Accepts GitHub tags like v0.3.0 and the Cargo version 0.3.0.
fn components(version: &str) -> Option<(u64, u64, u64)> {
    let version = version.trim().trim_start_matches(['v', 'V']);
    let core = version.split(['-', '+']).next()?;
    let mut parts = core.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

pub fn is_newer(release_tag: &str, local_version: &str) -> Option<bool> {
    Some(components(release_tag)? > components(local_version)?)
}

impl Status {
    pub fn from_result(result: Result<Option<String>, ()>, local: &str) -> Self {
        match result {
            Ok(Some(tag)) => match is_newer(&tag, local) {
                Some(true) => Self::Available(tag),
                Some(false) => Self::UpToDate,
                None => Self::Failed,
            },
            Ok(None) => Self::NoReleases,
            Err(()) => Self::Failed,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn local_response(headers: &str, body: &[u8]) -> Result<Vec<u8>, ()> {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let server = async {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            let mut buffer = [0; 1024];
            while !request.ends_with(b"\r\n\r\n") {
                let size = socket.read(&mut buffer).await.unwrap();
                assert!(size > 0 && request.len() < 16 * 1024);
                request.extend_from_slice(&buffer[..size]);
            }
            let head = format!("HTTP/1.1 200 OK\r\n{headers}Connection: close\r\n\r\n");
            socket.write_all(head.as_bytes()).await.unwrap();
            // A client rejecting an oversized body may close before we finish.
            let _ = socket.write_all(body).await;
        };
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let read = async { read_release_body(client.get(url).send().await.unwrap()).await };
        let (_, result) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(server, read)
        }).await.unwrap();
        result
    }

    #[tokio::test]
    async fn update_response_checks_declared_size() {
        let valid = br#"{"tag_name":"v0.5.2"}"#;
        let header = format!("Content-Length: {}\r\n", valid.len());
        assert_eq!(local_response(&header, valid).await.unwrap(), valid.to_vec());
        let header = format!("Content-Length: {}\r\n", MAX_RELEASE_BODY + 1);
        assert!(local_response(&header, b"").await.is_err());
    }

    #[tokio::test]
    async fn update_response_checks_chunked_size() {
        let mut body = format!("{:x}\r\n", MAX_RELEASE_BODY).into_bytes();
        body.extend(std::iter::repeat_n(b'x', MAX_RELEASE_BODY));
        body.extend_from_slice(b"\r\n1\r\ny\r\n0\r\n\r\n");
        assert!(local_response("Transfer-Encoding: chunked\r\n", &body).await.is_err());
    }

    #[test]
    fn published_release_status_and_invalid_input() {
        use serde_json::json;
        let status = |response| Status::from_result(published_tag(&response), "0.6.1");
        assert_eq!(status(json!({"tag_name":"v0.10.0"})), Status::Available("v0.10.0".into()));
        assert_eq!(status(json!({"tag_name":"v0.6.1"})), Status::UpToDate);
        assert_eq!(status(json!({"tag_name":"0.5.20"})), Status::UpToDate);
        assert_eq!(status(json!({"tag_name":"v1.0.0","draft":true})), Status::NoReleases);
        assert_eq!(status(json!({"tag_name":"v1.0.0","prerelease":true})), Status::NoReleases);
        for bad in [json!({}), json!({"tag_name":"latest"}), json!({"tag_name":"v9.0.0-https://example.com"})] {
            assert_eq!(status(bad), Status::Failed);
        }
        assert_eq!(Status::from_result(Ok(None), "0.6.1"), Status::NoReleases);
        assert_eq!(Status::from_result(Err(()), "0.6.1"), Status::Failed);
    }

    #[test]
    fn numeric_version_comparison() {
        assert_eq!(is_newer("v0.3.0", "0.2.9"), Some(true));
        assert_eq!(is_newer("v0.4.10", "0.4.9"), Some(true));
        assert_eq!(is_newer("v0.4.3", "0.4.3"), Some(false));
        assert_eq!(is_newer("v0.4.2", "0.4.3"), Some(false));
        assert_eq!(is_newer("v1.0.0", "0.99.99"), Some(true));
        assert_eq!(is_newer("not-a-version", "0.4.3"), None);
        assert_eq!(is_newer("v0.4", "0.4.3"), None);
    }
}
