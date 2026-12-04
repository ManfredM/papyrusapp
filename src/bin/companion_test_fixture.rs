//! System-test fixture driving `papyrus_companion::Client` against the real `papyrus` server (REQ-PAP-432 / ST-PAP-424).

use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{anyhow, bail, Context, Result};
use papyrus_companion::{
    new_secret, Client, ConversationSendOrigin, Document, Host, Identity, Library, PairingCode,
    Request, Response, Server, Source, WriteOperation, CAPABILITY_DOCUMENT_STREAM,
    CAPABILITY_LIBRARY_TREE, CAPABILITY_SEARCH,
};
use serde::{Deserialize, Serialize};
use tokio::io::AsyncReadExt;

#[derive(Serialize, Deserialize)]
struct FixtureState {
    secret: String,
    host: Host,
}

fn flag(args: &[String], name: &str) -> Result<String> {
    let key = format!("--{name}");
    args.windows(2)
        .find(|pair| pair[0] == key)
        .map(|pair| pair[1].clone())
        .ok_or_else(|| anyhow!("missing required option {key}"))
}

fn opt_flag(args: &[String], name: &str) -> Option<String> {
    let key = format!("--{name}");
    args.windows(2)
        .find(|pair| pair[0] == key)
        .map(|pair| pair[1].clone())
}

fn read_arg_or_file(value: &str) -> Result<String> {
    if let Some(path) = value.strip_prefix('@') {
        fs::read_to_string(path).with_context(|| format!("cannot read {path}"))
    } else {
        Ok(value.to_string())
    }
}

fn parse_source(value: &str) -> Result<Source> {
    match value {
        "local" => Ok(Source::Local),
        "inbox" => Ok(Source::Inbox),
        "publication" => Ok(Source::Publication),
        other => bail!("unsupported source {other}"),
    }
}

async fn connect_authenticated(
    state_path: &PathBuf,
) -> Result<(Client, Result<Response, Response>)> {
    let raw = fs::read_to_string(state_path)
        .with_context(|| format!("cannot read state file {}", state_path.display()))?;
    let state: FixtureState = serde_json::from_str(&raw)?;
    let mut client = Client::bind(&state.secret, true)
        .await
        .map_err(|e| anyhow!(e.0))?;
    client
        .connect(&state.host)
        .await
        .map_err(|e| anyhow!(e.0))?;
    let identities = client
        .request(&Request::Identities {})
        .await
        .map_err(|e| anyhow!(e.0))?;
    match identities {
        ok @ Response::Identities { .. } => Ok((client, Ok(ok))),
        other => Ok((client, Err(other))),
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let sub = args.get(1).map(String::as_str).unwrap_or("");
    let rest = if args.len() > 2 { &args[2..] } else { &[] };
    match sub {
        "pair" => {
            let state = PathBuf::from(flag(rest, "state")?);
            let qr = flag(rest, "qr")?;
            let name = opt_flag(rest, "name").unwrap_or_else(|| "Fixture iPhone".into());
            let qr_text = read_arg_or_file(&qr)?;
            let code = PairingCode::parse(qr_text.trim()).map_err(|e| anyhow!(e.0))?;
            let secret = new_secret().map_err(|e| anyhow!(e.0))?;
            let mut client = Client::bind(&secret, true)
                .await
                .map_err(|e| anyhow!(e.0))?;
            let paired = client.pair(&code, &name).await.map_err(|e| anyhow!(e.0))?;
            let fingerprint = match paired {
                Response::Paired { device } => device,
                other => bail!("unexpected pair response: {other:?}"),
            };
            let identities = client
                .request(&Request::Identities {})
                .await
                .map_err(|e| anyhow!(e.0))?;
            let (id_list, capabilities) = match identities {
                Response::Identities {
                    identities,
                    capabilities,
                } => (identities, capabilities),
                other => bail!("unexpected identities response: {other:?}"),
            };
            let saved = FixtureState {
                secret,
                host: code.host,
            };
            fs::write(&state, serde_json::to_vec_pretty(&saved)?)?;
            println!(
                "{}",
                serde_json::json!({
                    "paired": true,
                    "fingerprint": fingerprint,
                    "capabilities": capabilities,
                    "identities": id_list,
                })
            );
            client.close().await;
        }
        "write" => {
            let state = PathBuf::from(flag(rest, "state")?);
            let identity = flag(rest, "identity")?;
            let source = parse_source(&flag(rest, "source")?)?;
            let document_id = flag(rest, "document-id")?;
            let ops_json = flag(rest, "ops-json")?;
            let ops_text = read_arg_or_file(&ops_json)?;
            let ops: Vec<WriteOperation> = serde_json::from_str(&ops_text)?;
            let (mut client, auth) = connect_authenticated(&state).await?;
            match auth {
                Err(Response::Refused) => {
                    println!("{}", serde_json::json!({"status": "refused"}));
                    client.close().await;
                    return Ok(());
                }
                Err(other) => {
                    println!(
                        "{}",
                        serde_json::json!({"status": "unexpected", "response": other})
                    );
                    client.close().await;
                    return Ok(());
                }
                Ok(_) => {}
            }
            let out = match client
                .write_state(&identity, source, &document_id, ops)
                .await
            {
                Ok(Response::StateWritten { document, outcomes }) => serde_json::json!({
                    "status": "state_written",
                    "document": document,
                    "outcomes": outcomes,
                }),
                Ok(Response::Refused) => serde_json::json!({"status": "refused"}),
                Ok(Response::Error { message }) => {
                    serde_json::json!({"status": "error", "message": message})
                }
                Ok(other) => serde_json::json!({"status": "unexpected", "response": other}),
                Err(err) => serde_json::json!({"status": "transport_error", "message": err.0}),
            };
            println!("{out}");
            client.close().await;
        }
        "reader-state" => {
            let state = PathBuf::from(flag(rest, "state")?);
            let identity = flag(rest, "identity")?;
            let source = parse_source(&flag(rest, "source")?)?;
            let document_id = flag(rest, "document-id")?;
            let (mut client, auth) = connect_authenticated(&state).await?;
            if let Err(other) = auth {
                println!(
                    "{}",
                    serde_json::json!({"status": "refused", "response": other})
                );
                client.close().await;
                return Ok(());
            }
            let out = match client.reader_state(&identity, source, &document_id).await {
                Ok(Response::ReaderState { document, state }) => serde_json::json!({
                    "status": "reader_state",
                    "document": document,
                    "state": state,
                }),
                Ok(Response::Refused) => serde_json::json!({"status": "refused"}),
                Ok(Response::Error { message }) => {
                    serde_json::json!({"status": "error", "message": message})
                }
                Ok(other) => serde_json::json!({"status": "unexpected", "response": other}),
                Err(err) => serde_json::json!({"status": "transport_error", "message": err.0}),
            };
            println!("{out}");
            client.close().await;
        }
        "documents" => {
            let state = PathBuf::from(flag(rest, "state")?);
            let identity = flag(rest, "identity")?;
            let (mut client, auth) = connect_authenticated(&state).await?;
            if let Err(other) = auth {
                println!(
                    "{}",
                    serde_json::json!({"status": "refused", "response": other})
                );
                client.close().await;
                return Ok(());
            }
            let out = match client
                .request(&Request::Documents {
                    identity,
                    offset: 0,
                })
                .await
            {
                Ok(resp) => serde_json::json!({"status": "ok", "response": resp}),
                Err(err) => serde_json::json!({"status": "transport_error", "message": err.0}),
            };
            println!("{out}");
            client.close().await;
        }
        "conversation-read" => {
            let state = PathBuf::from(flag(rest, "state")?);
            let identity = flag(rest, "identity")?;
            let source = parse_source(&flag(rest, "source")?)?;
            let document_id = flag(rest, "document-id")?;
            let (mut client, auth) = connect_authenticated(&state).await?;
            if let Err(other) = auth {
                println!(
                    "{}",
                    serde_json::json!({"status": "refused", "response": other})
                );
                client.close().await;
                return Ok(());
            }
            let out = match client
                .read_conversation(&identity, source, &document_id, 0, None)
                .await
            {
                Ok(resp) => serde_json::json!({"status": "ok", "response": resp}),
                Err(err) => serde_json::json!({"status": "transport_error", "message": err.0}),
            };
            println!("{out}");
            client.close().await;
        }
        "conversation-status" => {
            let state = PathBuf::from(flag(rest, "state")?);
            let identity = flag(rest, "identity")?;
            let source = parse_source(&flag(rest, "source")?)?;
            let document_id = flag(rest, "document-id")?;
            let (mut client, auth) = connect_authenticated(&state).await?;
            if let Err(other) = auth {
                println!(
                    "{}",
                    serde_json::json!({"status": "refused", "response": other})
                );
                client.close().await;
                return Ok(());
            }
            let out = match client
                .conversation_status(&identity, source, &document_id, 0)
                .await
            {
                Ok(resp) => serde_json::json!({"status": "ok", "response": resp}),
                Err(err) => serde_json::json!({"status": "transport_error", "message": err.0}),
            };
            println!("{out}");
            client.close().await;
        }
        "conversation-send" => {
            let state = PathBuf::from(flag(rest, "state")?);
            let identity = flag(rest, "identity")?;
            let source = parse_source(&flag(rest, "source")?)?;
            let document_id = flag(rest, "document-id")?;
            let client_id = flag(rest, "client-id")?;
            let text = flag(rest, "text")?;
            let (mut client, auth) = connect_authenticated(&state).await?;
            if let Err(other) = auth {
                println!(
                    "{}",
                    serde_json::json!({"status": "refused", "response": other})
                );
                client.close().await;
                return Ok(());
            }
            let out = match client
                .send_conversation(
                    &identity,
                    source,
                    &document_id,
                    &client_id,
                    ConversationSendOrigin::Composer,
                    &text,
                )
                .await
            {
                Ok(resp) => serde_json::json!({"status": "ok", "response": resp}),
                Err(err) => serde_json::json!({"status": "transport_error", "message": err.0}),
            };
            println!("{out}");
            client.close().await;
        }
        "conversation-stop" => {
            let state = PathBuf::from(flag(rest, "state")?);
            let identity = flag(rest, "identity")?;
            let source = parse_source(&flag(rest, "source")?)?;
            let document_id = flag(rest, "document-id")?;
            let (mut client, auth) = connect_authenticated(&state).await?;
            if let Err(other) = auth {
                println!(
                    "{}",
                    serde_json::json!({"status": "refused", "response": other})
                );
                client.close().await;
                return Ok(());
            }
            let out = match client
                .stop_conversation(&identity, source, &document_id)
                .await
            {
                Ok(resp) => serde_json::json!({"status": "ok", "response": resp}),
                Err(err) => serde_json::json!({"status": "transport_error", "message": err.0}),
            };
            println!("{out}");
            client.close().await;
        }
        "serve-legacy" => {
            let root = PathBuf::from(flag(rest, "root")?);
            let identity_fp = "legacy-desktop".to_string();
            let doc = Document {
                identity: identity_fp.clone(),
                source: Source::Local,
                document_id: "legacy-doc".to_string(),
                version: None,
                title: "Legacy Form".to_string(),
                modified: "2026-12-01T10:00:00Z".to_string(),
                archived: false,
                immutable: false,
            };
            let html = r#"<!doctype html><html><body style="padding:24px;font-family:-apple-system,sans-serif">
<h1>Legacy Form</h1>
<div style="display:flex;align-items:center;gap:12px;margin:16px 0">
  <input id="entry-check" type="checkbox" aria-label="Confirm item" title="Confirm item" style="width:36px;height:36px">
  <label for="entry-check" style="font-size:20px">Confirm item</label>
</div>
<p id="check-status">Unchecked</p>
<script type="application/json" data-papyrus-state>{"checked":false}</script>
<script>
(function(){
  var s = papyrus.state.get();
  var cb = document.getElementById('entry-check');
  var status = document.getElementById('check-status');
  function sync(val){
    cb.checked = !!val;
    status.textContent = cb.checked ? 'Checked' : 'Unchecked';
  }
  sync(s.checked);
  cb.addEventListener('change', function(){
    sync(cb.checked);
    papyrus.state.set('checked', cb.checked);
  });
})();
</script>
</body></html>"#.to_string();

            struct LegacyLibrary {
                identity_fp: String,
                doc: Document,
                html: String,
            }

            #[async_trait::async_trait]
            impl Library for LegacyLibrary {
                async fn read(&self, request: Request) -> papyrus_companion::Result<Response> {
                    match request {
                        Request::Identities {} => Ok(Response::Identities {
                            identities: vec![Identity {
                                fingerprint: self.identity_fp.clone(),
                                display_name: "Legacy Desktop".to_string(),
                                state: "established".to_string(),
                            }],
                            // Intentionally omit CAPABILITY_DOCUMENT_STATE (`document_state_v1`) to simulate a pre-#1739 desktop.
                            capabilities: vec![
                                CAPABILITY_LIBRARY_TREE.to_string(),
                                CAPABILITY_SEARCH.to_string(),
                                CAPABILITY_DOCUMENT_STREAM.to_string(),
                            ],
                        }),
                        Request::LibraryTree { identity, archived }
                            if identity == self.identity_fp =>
                        {
                            Ok(Response::LibraryTree {
                                identity,
                                archived,
                                generation: "legacy-gen-1".to_string(),
                                folders: Vec::new(),
                                documents: if archived {
                                    Vec::new()
                                } else {
                                    vec![self.doc.clone()]
                                },
                                inbox: Vec::new(),
                                publications: Vec::new(),
                            })
                        }
                        Request::Documents { identity, .. } if identity == self.identity_fp => {
                            Ok(Response::Documents {
                                identity,
                                documents: vec![self.doc.clone()],
                                next_offset: None,
                            })
                        }
                        Request::Read {
                            identity,
                            source,
                            document_id,
                            ..
                        } if identity == self.identity_fp
                            && source == Source::Local
                            && document_id == self.doc.document_id =>
                        {
                            Ok(Response::Content {
                                document: self.doc.clone(),
                                html: self.html.clone(),
                            })
                        }
                        _ => Err(papyrus_companion::Error(
                            "Document is unavailable on legacy fixture",
                        )),
                    }
                }
            }

            let server = Server::bind(
                &root,
                Arc::new(LegacyLibrary {
                    identity_fp,
                    doc,
                    html,
                }),
                false,
            )
            .await
            .map_err(|e| anyhow!(e.0))?;
            let code = server.pairing().await.map_err(|e| anyhow!(e.0))?;
            println!(
                "{}",
                serde_json::json!({ "qr": serde_json::to_string(&code)? })
            );
            std::io::stdout().flush()?;

            let mut stdin = tokio::io::stdin();
            let mut buf = [0u8; 16];
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {},
                _ = async {
                    loop {
                        match stdin.read(&mut buf).await {
                            Ok(0) | Err(_) => break,
                            Ok(_) => {}
                        }
                    }
                } => {},
            }
        }
        other => bail!("unknown companion_test_fixture command {other:?}"),
    }
    Ok(())
}
