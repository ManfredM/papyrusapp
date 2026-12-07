//! Secure, bounded acquisition of images referenced by HTTPS URLs.

use futures::StreamExt;
use reqwest::{header, redirect::Policy, Url};
use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

pub const MAX_REMOTE_IMAGE_BYTES: usize = 32 * 1024 * 1024;
const MAX_REDIRECTS: usize = 3;

fn public_ip(ip: IpAddr) -> bool {
    crate::website_browser::is_global_address(ip)
}

pub fn validate_url(raw: &str) -> Result<Url, &'static str> {
    let url = Url::parse(raw).map_err(|_| "the image link is not a valid URL")?;
    if url.scheme() != "https" {
        return Err("the image link must use HTTPS");
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("the image link must not contain credentials");
    }
    if url.fragment().is_some() {
        return Err("the image link must not contain a fragment");
    }
    if url.port().is_some_and(|port| port != 443) {
        return Err("the image link must use the standard HTTPS port");
    }
    if url.host_str().is_none() {
        return Err("the image link has no host");
    }
    Ok(url)
}

async fn resolve_public(url: &Url) -> Result<(String, SocketAddr), FetchFailure> {
    let host = url
        .host_str()
        .ok_or(FetchFailure::Url("the link has no host"))?
        .to_string();
    let addresses: Vec<SocketAddr> = tokio::net::lookup_host((host.as_str(), 443))
        .await
        .map_err(|_| FetchFailure::Unresolvable)?
        .collect();
    if addresses.is_empty() || addresses.iter().any(|address| !public_ip(address.ip())) {
        return Err(FetchFailure::NotPublic);
    }
    Ok((host, addresses[0]))
}

/// What a public HTTPS acquisition may ask for and keep (DET-PAP-232, and
/// DET-PAP-384 for web fonts, which share this boundary).
#[derive(Clone, Copy)]
pub struct Limits {
    pub accept: &'static str,
    pub user_agent: &'static str,
    pub max_bytes: usize,
}

/// Why an acquisition failed; each caller words it for its own reader.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FetchFailure {
    Url(&'static str),
    NotPermitted,
    Unresolvable,
    NotPublic,
    Prepare,
    Transport,
    TooManyRedirects,
    BadRedirect,
    Refused,
    TooLarge,
    Interrupted,
    TimedOut,
}

const IMAGE_LIMITS: Limits = Limits {
    accept: "image/*",
    user_agent: "Papyrus/0.6 remote-image",
    max_bytes: MAX_REMOTE_IMAGE_BYTES,
};

/// DET-PAP-232: fetch one public HTTPS image without ambient request authority.
pub async fn fetch(raw: &str) -> Result<Vec<u8>, String> {
    fetch_public(raw, IMAGE_LIMITS).await.map_err(|failure| {
        match failure {
            FetchFailure::Url(reason) => reason,
            FetchFailure::NotPermitted => "the image host is not permitted",
            FetchFailure::Unresolvable => "the image host could not be resolved",
            FetchFailure::NotPublic => "the image host is not a public Internet address",
            FetchFailure::Prepare => "the image request could not be prepared",
            FetchFailure::Transport => "the image could not be downloaded",
            FetchFailure::TooManyRedirects => "the image link redirected too many times",
            FetchFailure::BadRedirect => "the image redirect is invalid",
            FetchFailure::Refused => "the image server refused the request",
            FetchFailure::TooLarge => "the image is larger than 32 MiB",
            FetchFailure::Interrupted => "the image download was interrupted",
            FetchFailure::TimedOut => "the image download timed out",
        }
        .to_string()
    })
}

fn check_host_allowed<F>(url: &Url, allow_host: &mut F) -> Result<(), FetchFailure>
where
    F: FnMut(&str) -> bool,
{
    let host = url
        .host_str()
        .ok_or(FetchFailure::Url("the link has no host"))?
        .to_ascii_lowercase();
    if !allow_host(&host) {
        return Err(FetchFailure::NotPermitted);
    }
    Ok(())
}

fn resolve_redirect_target<F>(
    current: &Url,
    location: &str,
    allow_host: &mut F,
) -> Result<Url, FetchFailure>
where
    F: FnMut(&str) -> bool,
{
    let next = validate_url(
        current
            .join(location)
            .map_err(|_| FetchFailure::BadRedirect)?
            .as_str(),
    )
    .map_err(FetchFailure::Url)?;
    check_host_allowed(&next, allow_host)?;
    Ok(next)
}

/// One public HTTPS GET under DET-PAP-232's rules: validated and pinned
/// destination per hop, manual redirects (at most three), no proxy, cookies or
/// credentials, bounded time and a streamed size ceiling.
pub async fn fetch_public(raw: &str, limits: Limits) -> Result<Vec<u8>, FetchFailure> {
    fetch_public_with_host_check(raw, limits, |_| true).await
}

/// Like `fetch_public`, additionally requiring `allow_host` on the initial
/// URL host and every redirect hop destination host before DNS resolution.
pub async fn fetch_public_with_host_check<F>(
    raw: &str,
    limits: Limits,
    mut allow_host: F,
) -> Result<Vec<u8>, FetchFailure>
where
    F: FnMut(&str) -> bool + Send,
{
    let mut url = validate_url(raw).map_err(FetchFailure::Url)?;
    check_host_allowed(&url, &mut allow_host)?;
    let future = async {
        for redirect in 0..=MAX_REDIRECTS {
            let (host, address) = resolve_public(&url).await?;
            let client = crate::http_client::builder()
                .redirect(Policy::none())
                .no_proxy()
                .connect_timeout(Duration::from_secs(5))
                .resolve(&host, address)
                .user_agent(limits.user_agent)
                .build()
                .map_err(|_| FetchFailure::Prepare)?;
            let response = client
                .get(url.clone())
                .header(header::ACCEPT, limits.accept)
                .send()
                .await
                .map_err(|_| FetchFailure::Transport)?;
            if response.status().is_redirection() {
                if redirect == MAX_REDIRECTS {
                    return Err(FetchFailure::TooManyRedirects);
                }
                let location = response
                    .headers()
                    .get(header::LOCATION)
                    .and_then(|value| value.to_str().ok())
                    .ok_or(FetchFailure::BadRedirect)?;
                url = resolve_redirect_target(&url, location, &mut allow_host)?;
                continue;
            }
            if !response.status().is_success() {
                return Err(FetchFailure::Refused);
            }
            if response
                .content_length()
                .is_some_and(|length| length > limits.max_bytes as u64)
            {
                return Err(FetchFailure::TooLarge);
            }
            let mut bytes = Vec::new();
            let mut stream = response.bytes_stream();
            while let Some(chunk) = stream.next().await {
                let chunk = chunk.map_err(|_| FetchFailure::Interrupted)?;
                if bytes.len().saturating_add(chunk.len()) > limits.max_bytes {
                    return Err(FetchFailure::TooLarge);
                }
                bytes.extend_from_slice(&chunk);
            }
            return Ok(bytes);
        }
        unreachable!()
    };
    tokio::time::timeout(Duration::from_secs(20), future)
        .await
        .map_err(|_| FetchFailure::TimedOut)?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ut_pap_356_url_and_network_boundaries_fail_closed() {
        // CONFORMANCE: REQ-PAP-248 / UT-PAP-356
        // COUNTEREXAMPLE: A credentialed, non-HTTPS, private, mapped-private,
        // or documentation destination crosses the remote-image boundary.
        for raw in [
            "http://example.com/a.png",
            "https://u:p@example.com/a.png",
            "https://example.com:444/a.png",
            "https://example.com/a.png#x",
        ] {
            assert!(validate_url(raw).is_err(), "{raw}");
        }
        assert!(validate_url("https://example.com/a.png").is_ok());
        // CONFORMANCE: REQ-PAP-248 / UT-PAP-428
        // COUNTEREXAMPLE: remote_images accepts NAT64, IPv4-compatible, IPv4-translated, discard, Teredo, benchmarking, 6to4, or deprecated site-local IPv6 addresses.
        for ip in [
            "0.0.0.0",
            "10.0.0.1",
            "100.64.0.1",
            "127.0.0.1",
            "169.254.1.1",
            "172.16.0.1",
            "192.0.0.1",
            "192.0.2.1",
            "192.168.1.1",
            "198.18.0.1",
            "198.51.100.1",
            "203.0.113.1",
            "224.0.0.1",
            "240.0.0.1",
            "::",
            "::1",
            "::127.0.0.1",
            "::ffff:0:127.0.0.1",
            "64:ff9b::127.0.0.1",
            "64:ff9b:1::1",
            "100::1",
            "2001::1",
            "2001:2::1",
            "2002:7f00:1::1",
            "fc00::1",
            "fe80::1",
            "fec0::1",
            "ff02::1",
            "2001:db8::1",
            "::ffff:127.0.0.1",
            "::ffff:169.254.169.254",
        ] {
            assert!(!public_ip(ip.parse().unwrap()), "{ip}");
        }
        assert!(public_ip("93.184.216.34".parse().unwrap()));
    }

    #[tokio::test]
    async fn ut_pap_913_fetch_public_with_host_check_blocks_unpermitted_initial_and_redirect_hosts()
    {
        // CONFORMANCE: REQ-PAP-389 / UT-PAP-913
        // COUNTEREXAMPLE: a consented host redirects to an unconsented host and
        // the fetcher resolves/connects to the unconsented destination.
        let initial = fetch_public_with_host_check(
            "https://unconsented.example/a.woff2",
            IMAGE_LIMITS,
            |host| host == "cdn.example.org",
        )
        .await;
        assert_eq!(initial, Err(FetchFailure::NotPermitted));

        let origin = Url::parse("https://cdn.example.org/fonts/a.woff2").unwrap();
        let blocked =
            resolve_redirect_target(&origin, "https://Evil.Example/fonts/b.woff2", &mut |host| {
                host == "cdn.example.org"
            });
        assert_eq!(blocked, Err(FetchFailure::NotPermitted));

        let allowed = resolve_redirect_target(&origin, "/v2/b.woff2", &mut |host| {
            host == "cdn.example.org"
        })
        .unwrap();
        assert_eq!(allowed.as_str(), "https://cdn.example.org/v2/b.woff2");
    }
}
