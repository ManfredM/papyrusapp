//! REQ-PAP-388 / REQ-PAP-389 / DET-PAP-384 (issue #1485): web fonts a
//! document links to. The document never reaches the internet: after the
//! person consents to a source, Papyrus fetches each font once through the
//! public-HTTPS boundary it already uses for linked pictures, keeps it in a
//! device-local cache, and hands it to the editor, which inlines it into the
//! rendered frame (DD-186). The content policy stays local-only.
use std::collections::BTreeSet;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::time::SystemTime;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::remote_images::{fetch_public, FetchFailure, Limits};
use crate::ui_preferences::UiPreferenceStore;

/// The interface preference holding consent: `{"always": bool, "sources": [host…]}`.
pub const PREFERENCE_KEY: &str = "papyrus-web-fonts";
/// The cache directory beside the interface preferences.
pub const CACHE_DIR: &str = "web-fonts";
pub const MAX_FONT_BYTES: usize = 5 * 1024 * 1024;
pub const MAX_CACHE_BYTES: u64 = 64 * 1024 * 1024;
const MAX_SOURCES: usize = 256;

pub const FONT_LIMITS: Limits = Limits {
    accept: "font/woff2, font/woff, font/ttf, font/otf",
    user_agent: "Papyrus web-font",
    max_bytes: MAX_FONT_BYTES,
};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Preference {
    pub always: bool,
    pub sources: Vec<String>,
}

fn valid_host(host: &str) -> bool {
    if !(1..=253).contains(&host.len()) {
        return false;
    }
    let labels: Vec<&str> = host.split('.').collect();
    if labels.len() < 2 {
        return false;
    }
    if host.parse::<std::net::IpAddr>().is_ok() {
        return false;
    }
    if labels
        .last()
        .is_some_and(|tld| !tld.is_empty() && tld.bytes().all(|b| b.is_ascii_digit()))
    {
        return false;
    }
    labels.iter().all(|label| {
        (1..=63).contains(&label.len())
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    })
}

/// Absent means nothing is permitted; any other shape is refused.
pub fn parse(value: Option<&str>) -> Result<Preference, String> {
    let Some(text) = value else {
        return Ok(Preference::default());
    };
    let preference: Preference = serde_json::from_str(text).map_err(|_| {
        format!("{PREFERENCE_KEY} must be an object with \"always\" and \"sources\"")
    })?;
    if preference.sources.len() > MAX_SOURCES {
        return Err(format!("{PREFERENCE_KEY} names too many sources"));
    }
    let mut seen = BTreeSet::new();
    for source in &preference.sources {
        if !valid_host(source) {
            return Err(format!(
                "{PREFERENCE_KEY} names an invalid source: {source}"
            ));
        }
        if !seen.insert(source) {
            return Err(format!("{PREFERENCE_KEY} names {source} twice"));
        }
    }
    Ok(preference)
}

/// The stored consent; preferences that cannot be read permit nothing.
pub(crate) fn preference(store: &UiPreferenceStore) -> Preference {
    store
        .all()
        .ok()
        .and_then(|values| parse(values.get(PREFERENCE_KEY).map(String::as_str)).ok())
        .unwrap_or_default()
}

pub fn permitted(preference: &Preference, source: &str) -> bool {
    preference.always || preference.sources.iter().any(|known| known == source)
}

/// The media type the leading bytes prove, never what a server claims.
pub fn font_type(bytes: &[u8]) -> Option<&'static str> {
    match bytes.get(..4)? {
        b"wOF2" => Some("font/woff2"),
        b"wOFF" => Some("font/woff"),
        [0, 1, 0, 0] | b"true" => Some("font/ttf"),
        b"OTTO" => Some("font/otf"),
        _ => None,
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum FontError {
    NotPermitted,
    Unavailable,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Font {
    pub media_type: &'static str,
    pub bytes: Vec<u8>,
}

pub type LoadFuture<'a> = Pin<Box<dyn Future<Output = Result<Vec<u8>, FetchFailure>> + Send + 'a>>;

/// Where font bytes come from: the public network in production, a script in tests.
pub trait FontLoader: Send + Sync {
    fn load<'a>(&'a self, url: &'a str) -> LoadFuture<'a>;

    fn load_permitted<'a>(&'a self, _preference: &'a Preference, url: &'a str) -> LoadFuture<'a> {
        self.load(url)
    }
}

pub struct PublicLoader;

impl FontLoader for PublicLoader {
    fn load<'a>(&'a self, url: &'a str) -> LoadFuture<'a> {
        Box::pin(fetch_public(url, FONT_LIMITS))
    }

    fn load_permitted<'a>(&'a self, preference: &'a Preference, url: &'a str) -> LoadFuture<'a> {
        let preference = preference.clone();
        Box::pin(crate::remote_images::fetch_public_with_host_check(
            url,
            FONT_LIMITS,
            move |host| valid_host(host) && permitted(&preference, host),
        ))
    }
}

pub struct WebFontService<L: FontLoader = PublicLoader> {
    root: PathBuf,
    loader: L,
}

impl WebFontService<PublicLoader> {
    pub fn production(preferences_dir: &Path) -> Self {
        Self::with_loader(preferences_dir, PublicLoader)
    }
}

fn cache_name(url: &str) -> String {
    let digest = Sha256::digest(url.as_bytes());
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

impl<L: FontLoader> WebFontService<L> {
    pub fn with_loader(preferences_dir: &Path, loader: L) -> Self {
        Self {
            root: preferences_dir.join(CACHE_DIR),
            loader,
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// DET-PAP-384 item 4: permission first, then the cache, then one fetch.
    pub async fn get(&self, preference: &Preference, raw: &str) -> Result<Font, FontError> {
        let url = crate::remote_images::validate_url(raw).map_err(|_| FontError::NotPermitted)?;
        let source = url
            .host_str()
            .ok_or(FontError::NotPermitted)?
            .to_ascii_lowercase();
        if !valid_host(&source) || !permitted(preference, &source) {
            return Err(FontError::NotPermitted);
        }
        let directory = self.root.join(&source);
        let path = directory.join(cache_name(raw));
        if let Ok(bytes) = std::fs::read(&path) {
            if let Some(media_type) = font_type(&bytes) {
                if let Ok(file) = std::fs::File::options().write(true).open(&path) {
                    let _ = file.set_modified(SystemTime::now());
                }
                return Ok(Font { media_type, bytes });
            }
        }
        let bytes = self
            .loader
            .load_permitted(preference, raw)
            .await
            .map_err(|failure| match failure {
                FetchFailure::NotPermitted => FontError::NotPermitted,
                _ => FontError::Unavailable,
            })?;
        let media_type = font_type(&bytes).ok_or(FontError::Unavailable)?;
        std::fs::create_dir_all(&directory).map_err(|_| FontError::Unavailable)?;
        let temporary = directory.join(format!(".{}.partial", cache_name(raw)));
        let written =
            std::fs::write(&temporary, &bytes).and_then(|()| std::fs::rename(&temporary, &path));
        if written.is_err() {
            let _ = std::fs::remove_file(&temporary);
            return Err(FontError::Unavailable);
        }
        self.trim(MAX_CACHE_BYTES);
        Ok(Font { media_type, bytes })
    }

    /// Remove the least recently used fonts until the cache fits.
    pub fn trim(&self, limit: u64) {
        let mut files = Vec::new();
        let Ok(sources) = std::fs::read_dir(&self.root) else {
            return;
        };
        for source in sources.flatten() {
            let Ok(entries) = std::fs::read_dir(source.path()) else {
                continue;
            };
            for entry in entries.flatten() {
                if let Ok(meta) = entry.metadata() {
                    if meta.is_file() {
                        let used = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
                        files.push((used, meta.len(), entry.path()));
                    }
                }
            }
        }
        let mut total: u64 = files.iter().map(|(_, size, _)| size).sum();
        files.sort();
        for (_, size, path) in files {
            if total <= limit {
                break;
            }
            if std::fs::remove_file(&path).is_ok() {
                total = total.saturating_sub(size);
            }
        }
    }

    /// DET-PAP-384 item 5: without "always", only listed sources keep fonts.
    pub fn prune(&self, preference: &Preference) {
        if preference.always {
            return;
        }
        let Ok(sources) = std::fs::read_dir(&self.root) else {
            return;
        };
        for source in sources.flatten() {
            let name = source.file_name();
            let keep = name
                .to_str()
                .is_some_and(|name| preference.sources.iter().any(|known| known == name));
            if !keep {
                let _ = std::fs::remove_dir_all(source.path());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    pub(crate) struct Scripted {
        pub calls: Arc<AtomicUsize>,
        pub answer: Mutex<Result<Vec<u8>, FetchFailure>>,
    }

    impl FontLoader for Scripted {
        fn load<'a>(&'a self, _url: &'a str) -> LoadFuture<'a> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let answer = self.answer.lock().unwrap().clone();
            Box::pin(async move { answer })
        }
    }

    fn scripted(answer: Result<Vec<u8>, FetchFailure>) -> (Scripted, Arc<AtomicUsize>) {
        let calls = Arc::new(AtomicUsize::new(0));
        (
            Scripted {
                calls: calls.clone(),
                answer: Mutex::new(answer),
            },
            calls,
        )
    }

    const FONT: &str = "https://cdn.example.org/fonts/a-400.woff2";

    fn woff2() -> Vec<u8> {
        let mut bytes = b"wOF2".to_vec();
        bytes.extend_from_slice(&[7; 60]);
        bytes
    }

    fn listed(sources: &[&str]) -> Preference {
        Preference {
            always: false,
            sources: sources.iter().map(|s| s.to_string()).collect(),
        }
    }

    fn files(root: &Path) -> Vec<PathBuf> {
        let mut found = Vec::new();
        for source in std::fs::read_dir(root).into_iter().flatten().flatten() {
            for entry in std::fs::read_dir(source.path())
                .into_iter()
                .flatten()
                .flatten()
            {
                found.push(entry.path());
            }
        }
        found
    }

    #[test]
    fn ut_pap_913_preference_shapes_are_exact() {
        // CONFORMANCE: REQ-PAP-389 / UT-PAP-913
        // COUNTEREXAMPLE: a malformed consent value is stored, or an absent one permits a source.
        assert_eq!(parse(None).unwrap(), Preference::default());
        assert_eq!(
            parse(Some(r#"{"always":true,"sources":["cdn.jsdelivr.net"]}"#)).unwrap(),
            Preference {
                always: true,
                sources: vec!["cdn.jsdelivr.net".into()]
            }
        );
        let too_many = format!(
            r#"{{"always":false,"sources":[{}]}}"#,
            (0..=MAX_SOURCES)
                .map(|n| format!("\"h{n}.example\""))
                .collect::<Vec<_>>()
                .join(",")
        );
        let over_label = format!(
            r#"{{"always":false,"sources":["{}.example"]}}"#,
            "a".repeat(64)
        );
        for bad in [
            "[]",
            "true",
            r#"{"always":"yes","sources":[]}"#,
            r#"{"always":false}"#,
            r#"{"always":false,"sources":"cdn.jsdelivr.net"}"#,
            r#"{"always":false,"sources":[1]}"#,
            r#"{"always":false,"sources":[],"extra":1}"#,
            r#"{"always":false,"sources":["CDN.jsdelivr.net"]}"#,
            r#"{"always":false,"sources":["cdn.jsdelivr.net:443"]}"#,
            r#"{"always":false,"sources":[""]}"#,
            r#"{"always":false,"sources":["."]}"#,
            r#"{"always":false,"sources":[".."]}"#,
            r#"{"always":false,"sources":["a..b.example"]}"#,
            r#"{"always":false,"sources":[".fonts.example"]}"#,
            r#"{"always":false,"sources":["fonts.example."]}"#,
            r#"{"always":false,"sources":["-a.example"]}"#,
            r#"{"always":false,"sources":["a-.example"]}"#,
            r#"{"always":false,"sources":["localhost"]}"#,
            r#"{"always":false,"sources":["127.0.0.1"]}"#,
            r#"{"always":false,"sources":["192.168.1.1"]}"#,
            r#"{"always":false,"sources":["a.example","a.example"]}"#,
            over_label.as_str(),
            too_many.as_str(),
        ] {
            assert!(parse(Some(bad)).is_err(), "{bad}");
        }
        let preference = listed(&["cdn.jsdelivr.net"]);
        assert!(permitted(&preference, "cdn.jsdelivr.net"));
        assert!(!permitted(&preference, "fonts.gstatic.com"));
        assert!(permitted(
            &Preference {
                always: true,
                sources: vec![]
            },
            "fonts.gstatic.com"
        ));
        assert!(!permitted(&Preference::default(), "cdn.jsdelivr.net"));

        // The store refuses a malformed value and keeps the stored one.
        let dir = tempfile::tempdir().unwrap();
        let store = UiPreferenceStore::open(dir.path());
        let good = r#"{"always":false,"sources":["cdn.jsdelivr.net"]}"#;
        store.set(PREFERENCE_KEY, Some(good.into())).unwrap();
        assert!(store.set(PREFERENCE_KEY, Some("[]".into())).is_err());
        assert_eq!(store.all().unwrap().get(PREFERENCE_KEY).unwrap(), good);
        assert_eq!(preference_of(&store), listed(&["cdn.jsdelivr.net"]));
    }

    fn preference_of(store: &UiPreferenceStore) -> Preference {
        super::preference(store)
    }

    #[test]
    fn ut_pap_913_font_type_comes_from_leading_bytes() {
        // CONFORMANCE: REQ-PAP-389 / UT-PAP-913
        // COUNTEREXAMPLE: HTML, JSON or a picture is accepted as a font, or a real font is refused.
        assert_eq!(font_type(b"wOF2rest"), Some("font/woff2"));
        assert_eq!(font_type(b"wOFFrest"), Some("font/woff"));
        assert_eq!(font_type(&[0, 1, 0, 0, 9]), Some("font/ttf"));
        assert_eq!(font_type(b"truerest"), Some("font/ttf"));
        assert_eq!(font_type(b"OTTOrest"), Some("font/otf"));
        for other in [
            &b"<!doctype html>"[..],
            b"{\"name\":1}",
            b"\x89PNG\r\n\x1a\n",
            b"",
            b"wOF",
        ] {
            assert_eq!(font_type(other), None);
        }
        assert_eq!(FONT_LIMITS.max_bytes, 5 * 1024 * 1024);
        assert!(!FONT_LIMITS.accept.contains('*'));
    }

    #[tokio::test]
    async fn ut_pap_913_permission_cache_and_failure_branches() {
        // CONFORMANCE: REQ-PAP-389 / UT-PAP-913
        // COUNTEREXAMPLE: an unpermitted source is fetched or served from cache, non-font bytes are kept, or a failure leaves a file.
        let dir = tempfile::tempdir().unwrap();
        let (loader, calls) = scripted(Ok(woff2()));
        let service = WebFontService::with_loader(dir.path(), loader);
        let allowed = listed(&["cdn.example.org"]);

        // Unpermitted, insecure and invalid addresses never reach the loader,
        // even with a cached file present.
        let cached = service.root().join("cdn.example.org");
        std::fs::create_dir_all(&cached).unwrap();
        std::fs::write(cached.join(cache_name(FONT)), woff2()).unwrap();
        for (preference, url) in [
            (Preference::default(), FONT),
            (listed(&["other.example"]), FONT),
            (allowed.clone(), "http://cdn.example.org/fonts/a-400.woff2"),
            (allowed.clone(), "https://cdn.example.org:444/a.woff2"),
            (allowed.clone(), "https://u:p@cdn.example.org/a.woff2"),
            (allowed.clone(), "not a url"),
        ] {
            assert_eq!(
                service.get(&preference, url).await,
                Err(FontError::NotPermitted),
                "{url}"
            );
        }
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        std::fs::remove_dir_all(&cached).unwrap();

        // A permitted address loads once, is cached, and is served from the cache.
        let font = service.get(&allowed, FONT).await.unwrap();
        assert_eq!(font.media_type, "font/woff2");
        assert_eq!(font.bytes, woff2());
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(
            files(service.root()),
            vec![service
                .root()
                .join("cdn.example.org")
                .join(cache_name(FONT))]
        );
        assert_eq!(service.get(&allowed, FONT).await.unwrap(), font);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        // The address is not part of any file name.
        assert!(!cache_name(FONT).contains("woff2"));
        assert_eq!(cache_name(FONT).len(), 64);

        // Loader redirect/permission refusal maps to NotPermitted and caches nothing.
        {
            let dir = tempfile::tempdir().unwrap();
            let (loader, calls) = scripted(Err(FetchFailure::NotPermitted));
            let service = WebFontService::with_loader(dir.path(), loader);
            assert_eq!(
                service.get(&allowed, FONT).await,
                Err(FontError::NotPermitted)
            );
            assert_eq!(calls.load(Ordering::SeqCst), 1);
            assert!(files(service.root()).is_empty());
        }

        // Loader failure and non-font bytes answer unavailable and keep nothing.
        for answer in [
            Err(FetchFailure::NotPublic),
            Err(FetchFailure::TooLarge),
            Ok(b"{\"name\":\"@fontsource/merriweather\"}".to_vec()),
            Ok(Vec::new()),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let (loader, calls) = scripted(answer);
            let service = WebFontService::with_loader(dir.path(), loader);
            assert_eq!(
                service.get(&allowed, FONT).await,
                Err(FontError::Unavailable)
            );
            assert_eq!(calls.load(Ordering::SeqCst), 1);
            assert!(files(service.root()).is_empty());
        }

        // "always" permits any HTTPS source.
        let dir = tempfile::tempdir().unwrap();
        let (loader, _) = scripted(Ok(woff2()));
        let service = WebFontService::with_loader(dir.path(), loader);
        let always = Preference {
            always: true,
            sources: vec![],
        };
        assert!(service
            .get(&always, "https://fonts.example.net/b.woff2")
            .await
            .is_ok());
    }

    #[test]
    fn ut_pap_913_cache_is_bounded_and_forgets_sources() {
        // CONFORMANCE: REQ-PAP-389 / UT-PAP-913
        // COUNTEREXAMPLE: the cache grows without bound, evicts the newest font, or keeps a forgotten source's fonts.
        let dir = tempfile::tempdir().unwrap();
        let (loader, _) = scripted(Ok(woff2()));
        let service = WebFontService::with_loader(dir.path(), loader);
        let a = service.root().join("a.example");
        let b = service.root().join("b.example");
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        let old = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000);
        for (index, path) in [a.join("1"), b.join("2"), a.join("3")].iter().enumerate() {
            std::fs::write(path, vec![0u8; 100]).unwrap();
            std::fs::File::options()
                .write(true)
                .open(path)
                .unwrap()
                .set_modified(old + std::time::Duration::from_secs(index as u64))
                .unwrap();
        }
        service.trim(250);
        assert!(!a.join("1").exists());
        assert!(b.join("2").exists() && a.join("3").exists());
        service.trim(300);
        assert!(b.join("2").exists() && a.join("3").exists());

        // "always" keeps every source; otherwise only listed ones survive.
        service.prune(&Preference {
            always: true,
            sources: vec![],
        });
        assert!(a.exists() && b.exists());
        service.prune(&listed(&["b.example"]));
        assert!(!a.exists());
        assert!(b.exists());
        service.prune(&Preference::default());
        assert!(!b.exists());
        // A missing cache is not an error.
        service.prune(&Preference::default());
        service.trim(0);
    }
}
