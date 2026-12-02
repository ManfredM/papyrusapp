//! REQ-PAP-340 / DET-PAP-335: private, typed bridge to the AppKit host.
use std::{
    fs::OpenOptions,
    io::{BufRead, BufReader, Read, Write},
    net::{SocketAddr, TcpStream},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    time::Duration,
};

use serde::{Deserialize, Serialize};

use crate::local_sources::SourceError;

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Purpose {
    Chat,
    Download,
    Plugin,
    Library,
    /// Issue #1424 / REQ-PAP-340: folders and files, several at once, for a chat.
    ChatSources,
}

/// The most items one `chat_sources` selection may return (REQ-PAP-340).
pub(crate) const MAX_CHOSEN_ITEMS: usize = 100;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChosenKind {
    Directory,
    File,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChosenItem {
    pub path: PathBuf,
    pub kind: ChosenKind,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Endpoint {
    version: u8,
    port: u16,
    token: String,
}

#[derive(Serialize)]
struct Request<'a> {
    version: u8,
    token: &'a str,
    purpose: Purpose,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
enum Outcome {
    Selected {
        #[serde(default)]
        path: Option<PathBuf>,
        #[serde(default)]
        items: Option<Vec<ChosenItem>>,
    },
    Cancelled {},
    Error {
        message: String,
        /// Accepted so a typed refusal (`too_many_items`) parses; the
        /// message is what the author is shown.
        #[serde(default)]
        #[allow(dead_code)]
        code: Option<String>,
    },
}

fn failure(message: impl Into<String>) -> SourceError {
    SourceError::Picker(message.into())
}

fn decode_outcome(bytes: &[u8]) -> Result<Outcome, SourceError> {
    match serde_json::from_slice::<Outcome>(bytes)
        .map_err(|_| failure("the native folder chooser returned an invalid response"))?
    {
        Outcome::Error { message, .. } if !message.is_empty() => Err(failure(message)),
        Outcome::Error { .. } => Err(failure("the native folder chooser failed")),
        outcome => Ok(outcome),
    }
}

/// Every existing purpose selects exactly one directory.
fn decode_response(bytes: &[u8]) -> Result<Option<PathBuf>, SourceError> {
    match decode_outcome(bytes)? {
        Outcome::Selected {
            path: Some(path),
            items: None,
        } if path.is_absolute() => Ok(Some(path)),
        Outcome::Selected { .. } => Err(failure(
            "the native folder chooser returned an invalid path",
        )),
        _ => Ok(None),
    }
}

/// Issue #1424: `chat_sources` returns typed items and never a bare path.
fn decode_items(bytes: &[u8]) -> Result<Option<Vec<ChosenItem>>, SourceError> {
    match decode_outcome(bytes)? {
        Outcome::Selected {
            path: None,
            items: Some(items),
        } if !items.is_empty()
            && items.len() <= MAX_CHOSEN_ITEMS
            && items.iter().all(|item| item.path.is_absolute()) =>
        {
            Ok(Some(items))
        }
        Outcome::Selected { .. } => Err(failure(
            "the native folder chooser returned an invalid selection",
        )),
        _ => Ok(None),
    }
}

fn read_endpoint(path: &Path) -> Result<Endpoint, SourceError> {
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .map_err(|_| failure("the native folder chooser is unavailable; reopen the Papyrus app"))?;
    let info = file.metadata()?;
    if !info.is_file()
        || info.uid() != unsafe { libc::geteuid() }
        || info.mode() & 0o777 != 0o600
        || info.len() > 4096
    {
        return Err(failure("the native folder chooser endpoint is not private"));
    }
    let mut bytes = Vec::new();
    (&mut file).take(4097).read_to_end(&mut bytes)?;
    if bytes.len() > 4096 {
        return Err(failure("the native folder chooser endpoint is too large"));
    }
    let endpoint: Endpoint = serde_json::from_slice(&bytes)
        .map_err(|_| failure("the native folder chooser endpoint is invalid"))?;
    if endpoint.version != 1 || endpoint.port == 0 || endpoint.token.len() < 32 {
        return Err(failure("the native folder chooser endpoint is invalid"));
    }
    Ok(endpoint)
}

fn exchange(path: &Path, purpose: Purpose) -> Result<Option<PathBuf>, SourceError> {
    decode_response(&exchange_bytes(path, purpose)?)
}

fn exchange_items(path: &Path) -> Result<Option<Vec<ChosenItem>>, SourceError> {
    decode_items(&exchange_bytes(path, Purpose::ChatSources)?)
}

fn exchange_bytes(path: &Path, purpose: Purpose) -> Result<Vec<u8>, SourceError> {
    let endpoint = read_endpoint(path)?;
    let address = SocketAddr::from(([127, 0, 0, 1], endpoint.port));
    let mut stream =
        TcpStream::connect_timeout(&address, Duration::from_secs(5)).map_err(|_| {
            failure("the native folder chooser host is unavailable; reopen the Papyrus app")
        })?;
    stream.set_write_timeout(Some(Duration::from_secs(5)))?;
    stream.set_read_timeout(Some(Duration::from_secs(310)))?;
    let request = Request {
        version: 1,
        token: &endpoint.token,
        purpose,
    };
    let mut bytes = serde_json::to_vec(&request)
        .map_err(|_| failure("the native folder chooser request could not be encoded"))?;
    bytes.push(b'\n');
    stream.write_all(&bytes)?;
    let mut response = Vec::new();
    // Sized for MAX_CHOSEN_ITEMS full paths (DET-PAP-335).
    BufReader::new((&mut stream).take(RESPONSE_LIMIT as u64 + 1))
        .read_until(b'\n', &mut response)?;
    if response.len() > RESPONSE_LIMIT || response.last() != Some(&b'\n') {
        return Err(failure(
            "the native folder chooser connection ended without a valid response",
        ));
    }
    Ok(response)
}

const RESPONSE_LIMIT: usize = 262_144;

fn endpoint_path() -> Result<PathBuf, SourceError> {
    std::env::var_os("PAPYRUS_CHOOSER_ENDPOINT")
        .map(PathBuf::from)
        .ok_or_else(|| failure("the native folder chooser requires the Papyrus macOS app"))
}

pub(super) fn choose(purpose: Purpose) -> Result<Option<PathBuf>, SourceError> {
    exchange(&endpoint_path()?, purpose)
}

pub(super) fn choose_items() -> Result<Option<Vec<ChosenItem>>, SourceError> {
    exchange_items(&endpoint_path()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};
    use std::{
        fs,
        net::TcpListener,
        os::unix::fs::{symlink, PermissionsExt},
        process::Command,
        thread,
    };

    #[test]
    fn ut_pap_613_native_chooser_protocol() {
        // CONFORMANCE: REQ-PAP-340 / UT-PAP-613
        // COUNTEREXAMPLE: trimming the selected name changes the directory, or
        // cancellation/error/unknown data is accepted as a selected path.
        for (purpose, wire) in [
            (Purpose::Chat, "chat"),
            (Purpose::Download, "download"),
            (Purpose::Plugin, "plugin"),
            (Purpose::Library, "library"),
        ] {
            let value = serde_json::to_value(Request {
                version: 1,
                token: "distinct-token",
                purpose,
            })
            .unwrap();
            assert_eq!(value["version"], 1);
            assert_eq!(value["token"], "distinct-token");
            assert_eq!(value["purpose"], wire);
            assert_eq!(value.as_object().unwrap().len(), 3);
        }
        for path in [
            "/tmp/ leading and trailing ",
            "/tmp/Grüezi 日本語 \"quote\"\nfolder",
            "/",
        ] {
            assert_eq!(
                decode_response(
                    &serde_json::to_vec(&json!({"status":"selected","path":path})).unwrap()
                )
                .unwrap(),
                Some(PathBuf::from(path))
            );
        }
        assert_eq!(decode_response(br#"{"status":"cancelled"}"#).unwrap(), None);
        assert!(
            decode_response(br#"{"status":"error","message":"distinct native failure"}"#)
                .unwrap_err()
                .to_string()
                .contains("distinct native failure")
        );
        for invalid in [
            r#"{"status":"selected","path":""}"#,
            r#"{"status":"selected","path":"relative"}"#,
            r#"{"status":"selected"}"#,
            r#"{"status":"selected","path":null}"#,
            r#"{"status":"cancelled","path":"/tmp"}"#,
            r#"{"status":"selected","path":"/tmp","extra":true}"#,
            r#"{"status":"error","message":"failure","extra":true}"#,
            r#"{"status":"error","message":""}"#,
            r#"{"status":"error"}"#,
            r#"{"status":"unknown"}"#,
            "not json",
        ] {
            assert!(decode_response(invalid.as_bytes()).is_err(), "{invalid}");
        }
    }

    #[test]
    fn ut_pap_870_chat_sources_purpose() {
        // CONFORMANCE: REQ-PAP-340 / UT-PAP-870
        // COUNTEREXAMPLE: an existing purpose starts accepting files or a list,
        // or the new purpose returns an item without its kind.
        let value = serde_json::to_value(Request {
            version: 1,
            token: "distinct-token",
            purpose: Purpose::ChatSources,
        })
        .unwrap();
        assert_eq!(value["purpose"], "chat_sources");
        let selected = json!({"status":"selected","items":[
            {"path":"/tmp/Grüezi folder","kind":"directory"},
            {"path":"/tmp/notes \"one\".txt","kind":"file"}
        ]});
        assert_eq!(
            decode_items(&serde_json::to_vec(&selected).unwrap()).unwrap(),
            Some(vec![
                ChosenItem {
                    path: PathBuf::from("/tmp/Grüezi folder"),
                    kind: ChosenKind::Directory
                },
                ChosenItem {
                    path: PathBuf::from("/tmp/notes \"one\".txt"),
                    kind: ChosenKind::File
                },
            ])
        );
        assert_eq!(decode_items(br#"{"status":"cancelled"}"#).unwrap(), None);
        let too_many: Vec<Value> = (0..=MAX_CHOSEN_ITEMS)
            .map(|index| json!({"path": format!("/tmp/{index}"), "kind": "file"}))
            .collect();
        let at_limit = &too_many[..MAX_CHOSEN_ITEMS];
        assert_eq!(
            decode_items(
                &serde_json::to_vec(&json!({"status":"selected","items":at_limit})).unwrap()
            )
            .unwrap()
            .unwrap()
            .len(),
            MAX_CHOSEN_ITEMS
        );
        assert!(decode_items(
            br#"{"status":"error","message":"Choose at most 100 folders or files at a time.","code":"too_many_items"}"#
        )
        .unwrap_err()
        .to_string()
        .contains("at most 100"));
        for invalid in [
            json!({"status":"selected","items":too_many}),
            json!({"status":"selected","items":[]}),
            json!({"status":"selected","items":[{"path":"/tmp/a"}]}),
            json!({"status":"selected","items":[{"path":"/tmp/a","kind":"link"}]}),
            json!({"status":"selected","items":[{"path":"relative","kind":"file"}]}),
            json!({"status":"selected","items":[{"path":"/tmp/a","kind":"file","extra":1}]}),
            json!({"status":"selected","path":"/tmp/a"}),
            json!({"status":"selected","path":"/tmp/a","items":[{"path":"/tmp/a","kind":"file"}]}),
        ] {
            assert!(
                decode_items(&serde_json::to_vec(&invalid).unwrap()).is_err(),
                "{invalid}"
            );
        }
        // Every existing purpose still selects exactly one directory.
        for invalid in [
            json!({"status":"selected","items":[{"path":"/tmp/a","kind":"directory"}]}),
            json!({"status":"selected","path":"/tmp/a","items":[{"path":"/tmp/a","kind":"directory"}]}),
        ] {
            assert!(
                decode_response(&serde_json::to_vec(&invalid).unwrap()).is_err(),
                "{invalid}"
            );
        }
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("endpoint.json");
        let server = peer(&path, "chat_sources", format!("{selected}\n").into_bytes());
        assert_eq!(exchange_items(&path).unwrap().unwrap().len(), 2);
        server.join().unwrap();
    }

    fn endpoint(path: &Path, port: u16) {
        fs::write(path, serde_json::to_vec(&json!({"version":1,"port":port,"token":"a-distinct-private-token-at-least-32-chars"})).unwrap()).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
    }

    fn peer(path: &Path, purpose: &'static str, response: Vec<u8>) -> thread::JoinHandle<()> {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        endpoint(path, listener.local_addr().unwrap().port());
        thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(10)))
                .unwrap();
            let mut line = String::new();
            BufReader::new(&stream).read_line(&mut line).unwrap();
            let request: Value = serde_json::from_str(&line).unwrap();
            assert_eq!(request["version"], 1);
            assert_eq!(
                request["token"],
                "a-distinct-private-token-at-least-32-chars"
            );
            assert_eq!(request["purpose"], purpose);
            assert_eq!(request.as_object().unwrap().len(), 3);
            // Oversized response may be rejected before the last bytes arrive.
            let _ = stream.write_all(&response);
        })
    }

    #[test]
    fn it_pap_249_native_chooser_transport_and_domain_contracts() {
        // CONFORMANCE: REQ-PAP-340 / IT-PAP-249
        // COUNTEREXAMPLE: a stale host endpoint is cached, malformed transport
        // becomes cancellation, or a domain wrapper sends the wrong purpose.
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("endpoint.json");
        let selected = "/tmp/ unusual 日本語 \"folder\"\n ";
        for purpose in ["chat", "download", "plugin", "library"] {
            for kind in ["selected", "cancelled", "error"] {
                let (outcome, expected) = match kind {
                    "cancelled" => (json!({"status":"cancelled"}), "cancelled"),
                    "error" => (
                        json!({"status":"error","message":"distinct host failure"}),
                        "error:distinct host failure",
                    ),
                    _ => (json!({"status":"selected","path":selected}), selected),
                };
                let response = format!("{outcome}\n").into_bytes();
                let server = peer(&path, purpose, response);
                let output = Command::new(std::env::current_exe().unwrap())
                    .args([
                        "--exact",
                        "native_paths::chooser::tests::chooser_domain_process",
                        "--nocapture",
                    ])
                    .env("PAPYRUS_CHOOSER_ENDPOINT", &path)
                    .env("PAPYRUS_CHOOSER_CASE", purpose)
                    .env("PAPYRUS_CHOOSER_EXPECT", expected)
                    .env_remove("PAPYRUS_TEST_STORAGE_CANCEL")
                    .env_remove("PAPYRUS_TEST_STORAGE_ROOT")
                    .output()
                    .unwrap();
                server.join().unwrap();
                assert!(
                    output.status.success(),
                    "{}",
                    String::from_utf8_lossy(&output.stdout)
                );
            }
        }
        let missing_host = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "native_paths::chooser::tests::chooser_domain_process",
            ])
            .env_remove("PAPYRUS_CHOOSER_ENDPOINT")
            .env("PAPYRUS_CHOOSER_CASE", "chat")
            .env(
                "PAPYRUS_CHOOSER_EXPECT",
                "error:requires the Papyrus macOS app",
            )
            .output()
            .unwrap();
        assert!(
            missing_host.status.success(),
            "{}",
            String::from_utf8_lossy(&missing_host.stdout)
        );
        // Each exchange rereads the replacement record, as on host relaunch.
        for response in [
            b"{\"status\":\"cancelled\"}\n".to_vec(),
            b"{\"status\":\"selected\",\"path\":\"/tmp/new-host\"}\n".to_vec(),
        ] {
            let expected = decode_response(&response).unwrap();
            let server = peer(&path, "chat", response);
            assert_eq!(exchange(&path, Purpose::Chat).unwrap(), expected);
            server.join().unwrap();
        }
        for response in [
            Vec::new(),
            b"{\"status\":\"cancelled\"}".to_vec(),
            b"broken\n".to_vec(),
            b"{\"status\":\"error\",\"message\":\"host busy\"}\n".to_vec(),
            vec![b' '; 262_145],
        ] {
            let server = peer(&path, "library", response);
            assert!(exchange(&path, Purpose::Library).is_err());
            server.join().unwrap();
        }
        assert!(
            exchange(&path, Purpose::Chat).is_err(),
            "closed listener must fail"
        );
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(read_endpoint(&path).is_err());
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        let link = temp.path().join("link");
        symlink(&path, &link).unwrap();
        assert!(read_endpoint(&link).is_err());
        assert!(read_endpoint(temp.path()).is_err());
        assert!(read_endpoint(&temp.path().join("missing")).is_err());
        for record in [
            json!({"version":2,"port":23,"token":"a".repeat(32)}),
            json!({"version":1,"port":0,"token":"a".repeat(32)}),
            json!({"version":1,"port":23,"token":"short"}),
            json!({"version":1,"port":23,"token":"a".repeat(32),"extra":true}),
        ] {
            fs::write(&path, serde_json::to_vec(&record).unwrap()).unwrap();
            assert!(read_endpoint(&path).is_err());
        }
        fs::write(&path, [b' '; 4097]).unwrap();
        assert!(read_endpoint(&path).is_err());
        fs::write(&path, b"not json").unwrap();
        assert!(read_endpoint(&path).is_err());
    }

    #[test]
    fn chooser_domain_process() {
        let Ok(purpose) = std::env::var("PAPYRUS_CHOOSER_CASE") else {
            return;
        };
        let expected = std::env::var("PAPYRUS_CHOOSER_EXPECT").unwrap();
        let actual = match purpose.as_str() {
            "chat" => crate::native_paths::choose_directory()
                .map(Some)
                .map_err(|e| e.to_string()),
            "download" => {
                crate::native_paths::choose_download_directory().map_err(|e| e.to_string())
            }
            "plugin" => crate::native_paths::choose_plugin_directory(),
            "library" => crate::native_paths::choose_storage_directory().map_err(|e| e.to_string()),
            _ => panic!("unknown purpose"),
        };
        if let Some(message) = expected.strip_prefix("error:") {
            assert!(actual.unwrap_err().contains(message));
        } else if expected == "cancelled" && purpose == "chat" {
            assert!(actual
                .unwrap_err()
                .contains("folder selection was cancelled"));
        } else if expected == "cancelled" {
            assert_eq!(actual.unwrap(), None);
        } else {
            assert_eq!(actual.unwrap(), Some(PathBuf::from(expected)));
        }
    }
}
