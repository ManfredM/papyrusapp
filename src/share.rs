//! Document sharing (SYS-PAP-016, DET-PAP-026, DD-026): build a self-contained
//! *shareable* rendering of a document and hand it to the user's local email
//! program. The banners live ONLY on the shared copy — the stored
//! `document.html` and the editor canvas are never touched, so the store's
//! byte-exact round-trip (DET-PAP-025) is preserved. Papyrus never sends mail
//! itself: it launches the OS mail client with the document attached for the
//! user to address and send (REQ-PAP-045).

use std::cell::Cell;
use std::path::Path;
use std::rc::Rc;

use lol_html::html_content::Element;
use lol_html::{element, rewrite_str, RewriteStrSettings};

use crate::store::BODY_OPEN;

/// Closing body tag; the provenance panel is injected immediately before it.
const BODY_CLOSE: &str = "</body>";

/// Short marketing tagline shown under the attribution (REQ-PAP-046).
const TAGLINE: &str = "The universal document editor — your documents, truly yours.";

/// Permanent branded destination offered to recipients of shared documents
/// (REQ-PAP-046). This is an explicit navigation only; the banner loads no
/// resource from it while the document is opened or read offline.
const WEBSITE_URL: &str = "https://www.papyrusapp.net/";

/// The Papyrus sedge mark, inlined so the banner carries its own logo with no
/// external asset (it must render offline, anywhere). Kept byte-for-byte in sync
/// with `design-system/logo/papyrus-mark.svg`; the `xmlns` URL is dropped so the
/// mark loads no external resource. Brand colours are fixed and read cleanly on
/// the banner's light surface.
const LOGO: &str = "<svg viewBox=\"28 16 64 88\" width=\"26\" height=\"36\" role=\"img\" aria-label=\"Papyrus\" style=\"flex:none\">\
<line x1=\"60\" y1=\"98\" x2=\"60\" y2=\"56\" stroke=\"#6e8f4b\" stroke-width=\"6\" stroke-linecap=\"round\"/>\
<path d=\"M53 55 L67 55 L60 64 Z\" fill=\"#6e8f4b\"/>\
<g stroke=\"#6e8f4b\" stroke-width=\"3\" stroke-linecap=\"round\">\
<line x1=\"60\" y1=\"55\" x2=\"60\" y2=\"24\"/>\
<line x1=\"60\" y1=\"55\" x2=\"51\" y2=\"26\"/>\
<line x1=\"60\" y1=\"55\" x2=\"69\" y2=\"26\"/>\
<line x1=\"60\" y1=\"55\" x2=\"43\" y2=\"31\"/>\
<line x1=\"60\" y1=\"55\" x2=\"77\" y2=\"31\"/>\
<line x1=\"60\" y1=\"55\" x2=\"37\" y2=\"39\"/>\
<line x1=\"60\" y1=\"55\" x2=\"83\" y2=\"39\"/>\
<line x1=\"60\" y1=\"55\" x2=\"34\" y2=\"48\"/>\
<line x1=\"60\" y1=\"55\" x2=\"86\" y2=\"48\"/>\
</g>\
<g fill=\"#c9a227\">\
<circle cx=\"51\" cy=\"26\" r=\"3.6\"/>\
<circle cx=\"69\" cy=\"26\" r=\"3.6\"/>\
<circle cx=\"43\" cy=\"31\" r=\"3.6\"/>\
<circle cx=\"77\" cy=\"31\" r=\"3.6\"/>\
<circle cx=\"37\" cy=\"39\" r=\"3.6\"/>\
<circle cx=\"83\" cy=\"39\" r=\"3.6\"/>\
<circle cx=\"34\" cy=\"48\" r=\"3.6\"/>\
<circle cx=\"86\" cy=\"48\" r=\"3.6\"/>\
</g>\
<circle cx=\"60\" cy=\"24\" r=\"5\" fill=\"#ab4028\"/>\
</svg>";

/// The Papyrus attribution banner injected at the top of a shared document.
/// Fully inline-styled (a shared document carries arbitrary CSS, so the chrome
/// must not depend on it — the DD-021/DD-022 lesson) and loads no external
/// resource (it must render offline, anywhere). Follows the design system's
/// "Drafted with Papyrus" info banner: the inlined sedge {LOGO} beside a two-line
/// attribution and an explicit website navigation, with the token colours
/// (`--cool-soft`, `--line-2`, `--ink`, `--dim`) hard-coded because the shared
/// copy has no access to `tokens.css`.
fn attribution_banner() -> String {
    format!(
        "<div data-papyrus-share-banner style=\"box-sizing:border-box;display:flex;flex-wrap:wrap;align-items:center;gap:12px;width:100%;margin:0 0 1.25rem;padding:12px 16px;border:1px solid #dcc79b;border-radius:10px;background:#dbe5f0;color:#2c2a24;font-family:-apple-system,BlinkMacSystemFont,'Segoe UI',Roboto,Helvetica,Arial,sans-serif;line-height:1.4\">\
{LOGO}\
<span style=\"flex:1 1 240px;min-width:0;font-size:13px\">\
<b style=\"display:block;font-weight:700;color:#2c2a24\">Drafted with Papyrus</b>\
<small style=\"display:block;margin-top:1px;font-size:12px;font-weight:400;color:#7a6f4e\">{TAGLINE}</small>\
</span>\
<a href=\"{WEBSITE_URL}\" target=\"_blank\" rel=\"noopener noreferrer\" style=\"display:inline-block;flex:none;margin-left:auto;padding:6px 10px;border:1px solid #6e8f4b;border-radius:7px;color:#365126;background:#f7f3e8;font-size:12px;font-weight:700;text-decoration:none;white-space:nowrap\">Visit papyrusapp.net</a>\
</div>"
    )
}

/// The reader notice shown ONLY when the document needs JavaScript and the
/// reader has it disabled. `<noscript>` guarantees it is invisible when
/// JavaScript is enabled (REQ-PAP-046).
fn noscript_notice() -> &'static str {
    "<noscript><div data-papyrus-noscript style=\"box-sizing:border-box;display:block;width:100%;margin:0 0 1.25rem;padding:12px 16px;border:1px solid #f0c36d;border-radius:8px;background:#fff8e6;color:#5c4813;font-family:-apple-system,BlinkMacSystemFont,'Segoe UI',Roboto,Helvetica,Arial,sans-serif;font-size:13px;line-height:1.45\">\
<strong style=\"color:#7a5a12\">This document uses interactive features.</strong> Enable JavaScript in your browser for the full reading experience.\
</div></noscript>"
}

/// The provenance panel container (DET-PAP-030, REQ-PAP-055). Rendered hidden;
/// the filler script below reveals it *only* when the document carries a proof
/// block. An unpublished copy therefore makes no claim, rather than an empty one.
///
/// This panel must never assert that the document is authentic. It cannot know:
/// a `file://` document cannot read its own bytes (browsers block `fetch()` on
/// `file://`, and `outerHTML` is a re-serialisation of the parsed DOM, not the
/// received bytes), so no in-document script can recompute the content hash.
/// And even if it could, an attacker who altered the document would simply
/// alter the script. The panel reports claims; Papyrus reports conclusions
/// (`POST /api/verify`, REQ-PAP-054). See DD-033.
///
/// Inline-styled and offline, like every other injected element: the shared copy
/// carries arbitrary CSS and must render anywhere, forever.
///
/// Hidden via **inline `display:none`**, not by the `hidden` attribute alone.
/// `hidden` is a user-agent style (`display:none`), which any author style
/// overrides — including the inline `style` on this very element. A panel that
/// merely carried `hidden` rendered at full height in an unpublished copy,
/// showing empty slots: precisely the empty claim REQ-PAP-055 forbids. Found in
/// a real browser, not by any unit test. The filler script flips the inline
/// `display` when, and only when, a proof block is present. (Same DD-021/DD-022
/// lesson: injected chrome must never depend on the cascade behaving.)
const PROVENANCE_PANEL: &str = "<div data-papyrus-provenance hidden style=\"box-sizing:border-box;display:none;width:100%;margin:2rem 0 0;padding:14px 16px;border:1px solid #dcc79b;border-radius:10px;background:#f7f3e8;color:#2c2a24;font-family:-apple-system,BlinkMacSystemFont,'Segoe UI',Roboto,Helvetica,Arial,sans-serif;font-size:13px;line-height:1.5\"><b style=\"display:block;font-weight:700;margin-bottom:8px;color:#2c2a24\">Document provenance</b><div style=\"display:block;margin:0 0 3px\"><span style=\"display:inline-block;min-width:9.5em;color:#7a6f4e\">Signed by key</span><code data-slot=\"author\" style=\"font-family:ui-monospace,SFMono-Regular,Menlo,monospace;font-size:12px;word-break:break-all\"></code></div><div style=\"display:block;margin:0 0 3px\"><span style=\"display:inline-block;min-width:9.5em;color:#7a6f4e\">Recorded</span><span data-slot=\"recorded\"></span></div><div style=\"display:block;margin:0 0 3px\"><span style=\"display:inline-block;min-width:9.5em;color:#7a6f4e\">Content fingerprint</span><code data-slot=\"hash\" style=\"font-family:ui-monospace,SFMono-Regular,Menlo,monospace;font-size:12px;word-break:break-all\"></code></div><div style=\"display:block;margin:0 0 10px\"><span style=\"display:inline-block;min-width:9.5em;color:#7a6f4e\">Document</span><code data-slot=\"document\" style=\"font-family:ui-monospace,SFMono-Regular,Menlo,monospace;font-size:12px;word-break:break-all\"></code></div><small style=\"display:block;padding-top:9px;border-top:1px solid #e3d7bb;color:#7a6f4e;font-size:12px\">This document carries a signed record of its own origin. A document cannot vouch for itself \u{2014} anyone who altered it could have altered this panel too. To check independently, verify the file with Papyrus.</small></div>";

/// Fills the panel from the proof block, or leaves it hidden (DET-PAP-030).
///
/// `textContent` only, never `innerHTML`: in a tampered document every value
/// here is attacker-controlled. Performs no cryptography, opens no connection.
const PROVENANCE_SCRIPT: &str = "<script data-papyrus-provenance-script>(function(){function f(){var b=document.querySelector('script[type=\"application/papyrus-ledger+json\"]');var p=document.querySelector('[data-papyrus-provenance]');if(!b||!p){return}var e;try{e=JSON.parse(b.textContent)}catch(x){return}if(!e||typeof e!=='object'){return}var s=function(k,v){var n=p.querySelector('[data-slot=\"'+k+'\"]');if(n){n.textContent=(v==null?'':String(v))}};s('author',e.author);s('recorded',e.timestamp);s('hash',e.content_hash);s('document',e.document_id+' \u{2022} version '+(e.document_version==null?e.index:e.document_version));p.removeAttribute('hidden');p.style.display='block'}if(document.readyState==='loading'){document.addEventListener('DOMContentLoaded',f)}else{f()}})()</script>";

/// Plain-browser half of DET-PAP-160. The source is shared verbatim with the
/// JavaScript unit test; wrapping happens here because this script is transport
/// chrome, not authored document content. It is constant and offline, so the
/// canonical bytes remain deterministic and publication-specific-value-free.
const STATE_RUNTIME_SOURCE: &str = include_str!("../static/document-state-runtime.js");

fn state_runtime() -> String {
    format!("<script data-papyrus-state-runtime>{STATE_RUNTIME_SOURCE}</script>")
}

/// Build the **canonical rendering** from the stored standalone HTML (pure).
///
/// Formerly `shareable_html`. Renamed because these bytes *are* the artifact the
/// ledger signs (DD-031): the content hash is taken over exactly this output.
/// Calling it "shareable" invited reading it as a cosmetic transform, which is
/// how `publish` came to hash the *un-bannered* standalone while `email` shipped
/// the bannered copy — so a recipient's bytes could never match the record
/// (issue #19).
///
/// Injects, at the top of the body (right after the `<body data-papyrus-body>`
/// marker): the attribution banner (always), then — only when the document
/// itself contains a script — the `<noscript>` reader notice. Then, immediately
/// before the final `</body>`: the provenance panel and its filler script.
///
/// **Invariant (REQ-PAP-046):** the output carries *no publication-specific
/// value* — no hash, no signature, no timestamp. It is the input to the content
/// hash, so embedding anything derived from that hash would be circular. The
/// signed entry is added afterwards, by `proof::embed`.
///
/// Deterministic: the same standalone always yields byte-identical output.
/// Returns a new string; the input is never mutated (DET-PAP-026). If a marker
/// is absent the injection falls back so nothing is lost.
pub fn canonical_html(standalone: &str) -> String {
    // Keyed on the *document's own* scripts — decided before we inject ours.
    let interactive = standalone.contains("<script");
    let mut banners = attribution_banner();
    if interactive {
        banners.push_str(noscript_notice());
        banners.push_str(&state_runtime());
    }
    let with_banners = match standalone.find(BODY_OPEN) {
        Some(i) => {
            let at = i + BODY_OPEN.len();
            format!("{}{banners}{}", &standalone[..at], &standalone[at..])
        }
        None => format!("{banners}{standalone}"),
    };
    let panel = format!("{PROVENANCE_PANEL}{PROVENANCE_SCRIPT}");
    match with_banners.rfind(BODY_CLOSE) {
        Some(i) => format!("{}{panel}{}", &with_banners[..i], &with_banners[i..]),
        None => format!("{with_banners}{panel}"),
    }
}

/// REQ-PAP-393 / DET-PAP-393 (issue #1488): opening marker of the inert block
/// that carries a document's hand-over chain inside its signed content.
pub const HANDOVER_OPEN: &str =
    "<script type=\"application/papyrus-handover+json\" data-papyrus-handover>";
const SCRIPT_CLOSE: &str = "</script>";

/// The chain block: inert JSON with `<`, `>` and `&` escaped, so nothing in a
/// statement can close the element early.
fn handover_block(chain: &[crate::handover::HandoverStatement]) -> String {
    let json = serde_json::to_string(chain)
        .expect("hand-over statements serialize")
        .replace('&', "\\u0026")
        .replace('<', "\\u003c")
        .replace('>', "\\u003e");
    format!("{HANDOVER_OPEN}{json}{SCRIPT_CLOSE}")
}

/// `canonical_html` plus, for a handed-over document, its whole chain placed
/// right before the provenance panel, inside the bytes the publisher signs.
/// An empty chain yields exactly `canonical_html`.
pub fn canonical_html_with_handovers(
    standalone: &str,
    chain: &[crate::handover::HandoverStatement],
) -> String {
    let canonical = canonical_html(standalone);
    if chain.is_empty() {
        return canonical;
    }
    let block = handover_block(chain);
    match canonical.rfind(PROVENANCE_PANEL) {
        Some(at) => format!("{}{block}{}", &canonical[..at], &canonical[at..]),
        None => format!("{canonical}{block}"),
    }
}

/// The hand-over chain a published artifact carries, if any. `None` when it
/// carries none; an error when the block is present but unreadable.
pub fn handover_chain(
    artifact: &str,
) -> Option<Result<Vec<crate::handover::HandoverStatement>, serde_json::Error>> {
    let start = artifact.find(HANDOVER_OPEN)? + HANDOVER_OPEN.len();
    let end = start + artifact[start..].find(SCRIPT_CLOSE)?;
    Some(serde_json::from_str(&artifact[start..end]))
}

/// Remove the first hand-over chain block; an editable copy starts its own line.
fn strip_handover_block(mut source: String) -> String {
    let Some(start) = source.find(HANDOVER_OPEN) else {
        return source;
    };
    let Some(close) = source[start..].find(SCRIPT_CLOSE) else {
        return source;
    };
    source.replace_range(start..start + close + SCRIPT_CLOSE.len(), "");
    source
}

/// Recover the authored standalone rendering from a canonical received copy by
/// removing only Papyrus's deterministic transport chrome. The exact received
/// artifact remains stored separately; this derivative input prevents banners
/// and provenance claims from becoming editable document content.
pub fn authored_html(canonical: &str) -> String {
    let canonical = strip_handover_block(canonical.to_string());
    let exact = canonical
        .replacen(&attribution_banner(), "", 1)
        .replacen(noscript_notice(), "", 1)
        .replacen(&state_runtime(), "", 1)
        .replacen(PROVENANCE_PANEL, "", 1)
        .replacen(PROVENANCE_SCRIPT, "", 1);
    if !exact.contains("data-papyrus-share-banner")
        && !exact.contains("data-papyrus-noscript")
        && !exact.contains("data-papyrus-state-runtime")
        && !exact.contains("data-papyrus-provenance")
    {
        return exact;
    }

    // A legacy editable body may have passed through the store before this
    // cleanup and therefore carry durable passage anchors inside Papyrus's
    // deterministic rendered chrome. Exact byte removal above intentionally
    // remains the normal reversible path; this marker-bounded fallback removes
    // the same first reserved elements despite those injected anchor attrs.
    let banner = Rc::new(Cell::new(false));
    let runtime = Rc::new(Cell::new(false));
    let provenance = Rc::new(Cell::new(false));
    let provenance_script = Rc::new(Cell::new(false));
    let rewritten = rewrite_str(
        &exact,
        RewriteStrSettings::new()
            .append_element_content_handler(element!(
                "[data-papyrus-share-banner]",
                remove_first(Rc::clone(&banner))
            ))
            .append_element_content_handler(element!(
                "script[data-papyrus-state-runtime]",
                remove_first(Rc::clone(&runtime))
            ))
            .append_element_content_handler(element!(
                "[data-papyrus-provenance]",
                remove_first(Rc::clone(&provenance))
            ))
            .append_element_content_handler(element!(
                "script[data-papyrus-provenance-script]",
                remove_first(Rc::clone(&provenance_script))
            )),
    )
    .unwrap_or(exact);
    remove_marked_noscript(rewritten)
}

fn remove_first(
    seen: Rc<Cell<bool>>,
) -> impl FnMut(&mut Element<'_, '_>) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    move |element| {
        if !seen.replace(true) {
            element.remove();
        }
        Ok(())
    }
}

fn remove_marked_noscript(mut source: String) -> String {
    let Some(marker) = source.find("data-papyrus-noscript") else {
        return source;
    };
    let Some(start) = source[..marker].rfind("<noscript") else {
        return source;
    };
    let Some(open_end) = source[start..marker].find('>') else {
        return source;
    };
    let content_start = start + open_end + 1;
    let Some(close_rel) = source[content_start..].find("</noscript>") else {
        return source;
    };
    source.replace_range(start..content_start + close_rel + "</noscript>".len(), "");
    source
}

/// Where the shared copy went and how it was opened.
#[derive(Debug)]
pub enum Opened {
    /// The OS mail client was launched (names it, e.g. "mail").
    Mail(&'static str),
}

#[derive(Debug)]
pub enum ShareError {
    /// No mail integration for this OS — the prepared file is left for the user.
    Unsupported(String),
    /// The mail command failed to launch or exited non-zero.
    Launch(String),
}

impl std::fmt::Display for ShareError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ShareError::Unsupported(msg) => write!(f, "{msg}"),
            ShareError::Launch(msg) => write!(f, "could not open the email program: {msg}"),
        }
    }
}

impl std::error::Error for ShareError {}

/// Launch the user's default email program with `path` attached and `subject`
/// as the subject line (REQ-PAP-045). Papyrus composes; the user sends.
pub async fn open_in_mail(path: &Path, subject: &str) -> Result<Opened, ShareError> {
    let path_str = path.to_string_lossy().to_string();
    if cfg!(target_os = "macos") {
        let (bin, args) = macos_mail_attachment_argv(subject, &path_str);
        run_mail(tokio::process::Command::new(bin).args(args)).await?;
        Ok(Opened::Mail("mail"))
    } else if cfg!(target_os = "linux") {
        run_mail(
            tokio::process::Command::new("xdg-email")
                .arg("--subject")
                .arg(subject)
                .arg("--attach")
                .arg(&path_str),
        )
        .await?;
        Ok(Opened::Mail("mail"))
    } else {
        Err(ShareError::Unsupported(format!(
            "sending by email is not automated on this platform — the document was prepared at {path_str}; attach it to a message manually"
        )))
    }
}

pub const TEST_MAIL_SINK_ENV: &str = "PAPYRUS_TEST_MAIL_SINK";

fn append_test_mail_sink(subject: &str, body: &str) -> Result<Option<Opened>, ShareError> {
    if !crate::secrets::test_overrides_permitted() {
        return Ok(None);
    }
    let Ok(sink) = std::env::var(TEST_MAIL_SINK_ENV) else {
        return Ok(None);
    };
    let trimmed = sink.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let path = Path::new(trimmed);
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|e| ShareError::Launch(e.to_string()))?;
        }
    }
    use std::io::Write;
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|e| ShareError::Launch(e.to_string()))?;
    let line = serde_json::json!({
        "subject": subject,
        "body": body,
    })
    .to_string();
    writeln!(file, "{line}").map_err(|e| ShareError::Launch(e.to_string()))?;
    Ok(Some(Opened::Mail("test-sink")))
}

pub async fn open_email_draft(subject: &str, body: &str) -> Result<Opened, ShareError> {
    if let Some(opened) = append_test_mail_sink(subject, body)? {
        return Ok(opened);
    }
    if cfg!(target_os = "macos") {
        let (bin, args) = macos_mail_draft_argv(subject, body);
        run_mail(tokio::process::Command::new(bin).args(args)).await?;
        Ok(Opened::Mail("mail"))
    } else if cfg!(target_os = "linux") {
        run_mail(
            tokio::process::Command::new("xdg-email")
                .arg("--subject")
                .arg(subject)
                .arg("--body")
                .arg(body),
        )
        .await?;
        Ok(Opened::Mail("mail"))
    } else {
        Err(ShareError::Unsupported(
            "opening a draft email is not automated on this platform — copy the message manually"
                .into(),
        ))
    }
}

/// Platform handler selected for opening a prepared `.eml` draft (REQ-PAP-473).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EmlOpener {
    MacOpen,
    WindowsShellExecute,
    XdgOpen,
}

pub(crate) fn eml_opener(os: &str) -> Option<EmlOpener> {
    match os {
        "macos" => Some(EmlOpener::MacOpen),
        "windows" => Some(EmlOpener::WindowsShellExecute),
        "linux" => Some(EmlOpener::XdgOpen),
        _ => None,
    }
}

fn append_test_eml_sink(path: &Path) -> Result<Option<Opened>, ShareError> {
    if !crate::secrets::test_overrides_permitted() {
        return Ok(None);
    }
    let Ok(sink) = std::env::var(TEST_MAIL_SINK_ENV) else {
        return Ok(None);
    };
    let trimmed = sink.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let sink_path = Path::new(trimmed);
    if let Some(parent) = sink_path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|e| ShareError::Launch(e.to_string()))?;
        }
    }
    use std::io::Write;
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(sink_path)
        .map_err(|e| ShareError::Launch(e.to_string()))?;
    let line = serde_json::json!({
        "kind": "eml",
        "file": path.to_string_lossy(),
    })
    .to_string();
    writeln!(file, "{line}").map_err(|e| ShareError::Launch(e.to_string()))?;
    Ok(Some(Opened::Mail("test-sink")))
}

/// Open a prepared `.eml` draft in the user's default mail client (REQ-PAP-473).
pub async fn open_eml_draft(path: &Path) -> Result<Opened, ShareError> {
    if let Some(opened) = append_test_eml_sink(path)? {
        return Ok(opened);
    }
    let path_str = path.to_string_lossy().to_string();
    match eml_opener(std::env::consts::OS) {
        Some(EmlOpener::MacOpen) => {
            run_mail(tokio::process::Command::new("/usr/bin/open").arg(path)).await?;
            Ok(Opened::Mail("mail"))
        }
        Some(EmlOpener::WindowsShellExecute) => {
            shell_execute_eml(path)?;
            Ok(Opened::Mail("mail"))
        }
        Some(EmlOpener::XdgOpen) => {
            run_mail(tokio::process::Command::new("xdg-open").arg(path)).await?;
            Ok(Opened::Mail("mail"))
        }
        None => Err(ShareError::Unsupported(format!(
            "opening a draft email is not automated on this platform — the draft was prepared at {path_str}; open it with your email app"
        ))),
    }
}

#[cfg(windows)]
fn shell_execute_eml(path: &Path) -> Result<(), ShareError> {
    use windows_sys::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW};
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    let verb: Vec<u16> = "open".encode_utf16().chain(Some(0)).collect();
    let file: Vec<u16> = path
        .to_string_lossy()
        .encode_utf16()
        .chain(Some(0))
        .collect();
    // SAFETY: zeroed SHELLEXECUTEINFOW is the documented empty request; verb and
    // file are NUL-terminated UTF-16 buffers that outlive ShellExecuteExW.
    let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
    info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
    info.fMask = SEE_MASK_NOASYNC;
    info.lpVerb = verb.as_ptr();
    info.lpFile = file.as_ptr();
    info.nShow = SW_SHOWNORMAL;
    if unsafe { ShellExecuteExW(&mut info) } != 0 {
        Ok(())
    } else {
        Err(ShareError::Launch(
            "could not open the prepared email draft".into(),
        ))
    }
}

#[cfg(not(windows))]
fn shell_execute_eml(path: &Path) -> Result<(), ShareError> {
    Err(ShareError::Unsupported(format!(
        "opening a draft email is not automated on this platform — the draft was prepared at {}; open it with your email app",
        path.display()
    )))
}

async fn run_mail(cmd: &mut tokio::process::Command) -> Result<(), ShareError> {
    let status = cmd
        .status()
        .await
        .map_err(|e| ShareError::Launch(e.to_string()))?;
    if status.success() {
        Ok(())
    } else {
        Err(ShareError::Launch(format!(
            "mail command exited with {status}"
        )))
    }
}

pub(crate) fn macos_mail_attachment_argv(
    subject: &str,
    attachment_path: &str,
) -> (&'static str, Vec<String>) {
    const SCRIPT: &str = "on run argv\n\
        tell application \"Mail\"\n\
        set m to make new outgoing message with properties {subject:(item 1 of argv), visible:true}\n\
        tell m to make new attachment with properties {file name:(POSIX file (item 2 of argv))}\n\
        activate\n\
        end tell\n\
        end run";
    (
        "/usr/bin/osascript",
        vec![
            "-e".into(),
            SCRIPT.into(),
            "--".into(),
            subject.into(),
            attachment_path.into(),
        ],
    )
}

pub(crate) fn macos_mail_draft_argv(subject: &str, body: &str) -> (&'static str, Vec<String>) {
    const SCRIPT: &str = "on run argv\n\
        tell application \"Mail\"\n\
        set m to make new outgoing message with properties {subject:(item 1 of argv), content:(item 2 of argv), visible:true}\n\
        activate\n\
        end tell\n\
        end run";
    (
        "/usr/bin/osascript",
        vec![
            "-e".into(),
            SCRIPT.into(),
            "--".into(),
            subject.into(),
            body.into(),
        ],
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    // CONFORMANCE: REQ-PAP-393 / UT-PAP-935
    // COUNTEREXAMPLE: the chain block sits outside the signed bytes, leaks a raw '<', appears for a document with no chain, or survives into an editable copy.
    #[test]
    fn ut_pap_935_chain_block_is_signed_content_and_leaves_editable_copies() {
        let dir = tempfile::TempDir::new().unwrap();
        let key = |name: &str| {
            let profile = dir.path().join(name);
            std::fs::create_dir_all(&profile).unwrap();
            crate::ledger::identity::NodeIdentity::load_or_generate(&profile.join("node.key"))
                .unwrap()
        };
        let (x, y) = (key("x"), key("y"));
        let statement = crate::handover::HandoverStatement::sign(
            &x,
            "abcdef01-0123456789abcdef0123456789abcdef",
            &y.fingerprint(),
            None,
            crate::handover::LastPublication::default(),
            "2026-11-12T10:00:00Z</script><b>".into(),
        )
        .unwrap();
        let standalone = format!(
            "<!doctype html><html><head></head>{}<p>Body</p>{}</html>",
            crate::store::BODY_OPEN,
            crate::store::BODY_CLOSE
        );
        assert_eq!(
            canonical_html_with_handovers(&standalone, &[]),
            canonical_html(&standalone)
        );
        let with = canonical_html_with_handovers(&standalone, std::slice::from_ref(&statement));
        assert_eq!(with.matches(HANDOVER_OPEN).count(), 1);
        let block_at = with.find(HANDOVER_OPEN).unwrap();
        assert!(block_at < with.find("data-papyrus-provenance").unwrap());
        let inner_end = with[block_at..].find("</script>").unwrap() + block_at;
        assert!(!with[block_at + HANDOVER_OPEN.len()..inner_end].contains('<'));
        assert_eq!(
            handover_chain(&with).unwrap().unwrap(),
            vec![statement.clone()]
        );
        assert!(handover_chain(&canonical_html(&standalone)).is_none());
        // Inside the signed bytes: the content hash changes with the chain.
        assert_ne!(
            crate::ledger::content_hash(with.as_bytes()),
            crate::ledger::content_hash(canonical_html(&standalone).as_bytes())
        );
        assert_eq!(
            authored_html(&with),
            authored_html(&canonical_html(&standalone))
        );
    }

    /// Longest run of lowercase-hex characters — the shape of a SHA-256 digest
    /// (64) or an Ed25519 signature (128). Used to assert none is present.
    fn longest_hex_run(s: &str) -> usize {
        let (mut best, mut run) = (0usize, 0usize);
        for c in s.chars() {
            if c.is_ascii_digit() || ('a'..='f').contains(&c) {
                run += 1;
                best = best.max(run);
            } else {
                run = 0;
            }
        }
        best
    }

    fn standalone(body: &str) -> String {
        format!(
            "<!doctype html><html><head><style>x{{}}</style></head>\n{BODY_OPEN}{body}</body>\n</html>\n"
        )
    }

    /// UT-PAP-031 (traces to DET-PAP-026): canonical rendering banners.
    /// UT-PAP-174 (traces to DET-PAP-138, DET-PAP-139): anchors reach the
    /// signed bytes, publication never mints one, and determinism is untouched.
    #[test]
    fn ut_pap_174_publication_carries_anchors_and_mints_none() {
        let anchored = crate::tools::anchor("<h1>Report</h1><p>Body.</p>");
        let ids = crate::tools::anchors(&anchored);
        assert_eq!(ids.len(), 2, "the fixture is anchored");

        let out = canonical_html(&standalone(&anchored));
        for id in &ids {
            assert!(
                out.contains(id.as_str()),
                "anchor {id} reaches the signed bytes"
            );
        }
        assert_eq!(
            out,
            canonical_html(&standalone(&anchored)),
            "the same input always yields byte-identical output"
        );
        assert_eq!(
            authored_html(&out),
            standalone(&anchored),
            "transport chrome is still reversible, anchors intact"
        );

        // Publication is a pure function of its input: a document carrying no
        // anchors publishes exactly as it did before anchors existed, so no
        // publication-time minting can make the rendering non-deterministic.
        let bare = standalone("<h1>Report</h1>");
        let plain = canonical_html(&bare);
        assert!(
            !plain.contains(crate::tools::ANCHOR_ATTR),
            "publishing mints nothing"
        );
        assert_eq!(plain, canonical_html(&bare), "and stays deterministic");
    }

    #[test]
    fn ut_pap_031_canonical_rendering() {
        // Step 1: attribution banner, at the top of the body, inline-styled,
        // carrying the inlined Papyrus mark and one explicit website navigation.
        let plain = standalone("<h1>Report</h1><p>Body.</p>");
        let out = canonical_html(&plain);
        assert_eq!(authored_html(&out), plain, "transport chrome is reversible");
        assert!(
            out.contains("data-papyrus-share-banner"),
            "attribution banner present"
        );
        assert!(
            out.contains("Drafted with Papyrus"),
            "attribution text present"
        );
        assert!(out.contains(TAGLINE), "tagline present");
        assert!(
            out.contains("aria-label=\"Papyrus\""),
            "inlined Papyrus logo present"
        );
        assert!(out.contains("style="), "banner is inline-styled");
        assert!(
            out.contains(&format!("href=\"{WEBSITE_URL}\"")),
            "official website destination"
        );
        assert!(
            out.contains("Visit papyrusapp.net"),
            "visible website-link label"
        );
        assert!(
            out.contains("target=\"_blank\""),
            "website opens in a new browsing context"
        );
        assert!(
            out.contains("rel=\"noopener noreferrer\""),
            "new context cannot retain opener/referrer"
        );
        assert_eq!(
            out.matches("https://").count(),
            1,
            "one injected HTTPS navigation only"
        );
        assert!(!out.contains("http://"), "no insecure URL");
        for passive in ["<img", "<link", "script src="] {
            assert!(
                !out.contains(passive),
                "banner loads no passive external resource: {passive}"
            );
        }
        // Banner sits immediately after the body-open marker.
        let after = &out[out.find(BODY_OPEN).unwrap() + BODY_OPEN.len()..];
        assert!(
            after
                .trim_start()
                .starts_with("<div data-papyrus-share-banner"),
            "banner is first in body"
        );

        // Step 2: noscript notice only when the document has a script.
        assert!(
            !out.contains("<noscript"),
            "script-free doc → no noscript notice"
        );
        let scripted = standalone("<p>x</p><script>compute()</script>");
        let out2 = canonical_html(&scripted);
        assert!(
            out2.contains("<noscript"),
            "script-bearing doc → noscript notice"
        );
        assert!(
            out2.contains("Enable JavaScript"),
            "notice tells the reader to enable JS"
        );

        // Step 3: body preserved; input not mutated.
        assert!(
            out.contains("<h1>Report</h1><p>Body.</p>"),
            "document body preserved verbatim"
        );
        assert_eq!(
            plain,
            standalone("<h1>Report</h1><p>Body.</p>"),
            "input string not mutated"
        );

        // Step 4: no-marker fallback prepends the banner.
        let out3 = canonical_html("<p>loose</p>");
        assert!(
            out3.starts_with("<div data-papyrus-share-banner"),
            "banner prepended when no marker"
        );
        assert!(out3.contains("<p>loose</p>"), "content kept");
    }

    #[test]
    fn ut_pap_206_exported_interactive_artifact_carries_state_runtime() {
        // CONFORMANCE: REQ-PAP-175 / UT-PAP-206 — authored behavior uses the
        // documented interface directly; there is deliberately no fallback
        // shim in this fixture to hide a missing export runtime.
        // COUNTEREXAMPLE: the exported script reaches `papyrus.state.get()`
        // before Papyrus defines it, throws, and leaves the document's switch
        // listener uninstalled (issue #669).
        let body = "<script type=\"application/json\" data-papyrus-state>{\"version\":\"short\"}</script>\
<button id=\"long\">Long</button><script data-authored>\
var state=papyrus.state.get();document.querySelector('#long').onclick=function(){papyrus.state.set('version','long')};\
</script>";
        let source = standalone(body);
        let exported = canonical_html(&source);
        let runtime_at = exported
            .find("data-papyrus-state-runtime")
            .expect("interactive artifact carries the plain-browser state runtime");
        let authored_at = exported
            .find("data-authored")
            .expect("authored script remains present");

        assert!(
            runtime_at < authored_at,
            "runtime executes before authored code"
        );
        assert_eq!(
            exported.matches("data-papyrus-state-runtime").count(),
            1,
            "runtime is injected exactly once"
        );
        assert!(
            exported.contains("papyrus.state"),
            "runtime defines the public interface"
        );
        assert!(
            exported.contains("no-editor"),
            "session-only set reports why it was not saved"
        );
        for external_io in [
            "fetch(",
            "XMLHttpRequest",
            "localStorage",
            "sessionStorage",
            "window.postMessage",
            "parent.postMessage",
        ] {
            assert!(
                !exported[runtime_at..authored_at].contains(external_io),
                "plain-browser runtime performs no external I/O: {external_io}"
            );
        }
        // CONFORMANCE: REQ-PAP-433 / UT-PAP-206
        // COUNTEREXAMPLE: exported standalone runtime calls window.postMessage, parent.postMessage, or any postMessage outside the optional webkit.messageHandlers.{papyrusState,papyrusChat} bridge.
        let runtime = &exported[runtime_at..authored_at];
        assert!(runtime.contains("window.webkit.messageHandlers.papyrusState"));
        assert!(runtime.contains("window.webkit.messageHandlers.papyrusChat"));
        let webkit_bridge_posts = runtime.matches("papyrusState.postMessage").count()
            + runtime.matches("papyrusChat.postMessage").count()
            + runtime.matches("bridge.postMessage(").count()
            + runtime.matches("chatBridge.postMessage(").count();
        assert_eq!(
            runtime.matches("postMessage").count(),
            webkit_bridge_posts,
            "exported runtime may reference postMessage only through the optional WebKit messageHandlers bridge"
        );
        assert_eq!(
            authored_html(&exported),
            source,
            "transport runtime is reversible"
        );
        assert_eq!(
            canonical_html(&source),
            exported,
            "runtime injection is deterministic"
        );
        assert!(
            !canonical_html(&standalone("<p>Static</p>")).contains("data-papyrus-state-runtime"),
            "script-free artifacts do not gain a runtime"
        );
    }

    /// UT-PAP-036 (traces to DET-PAP-030, DET-PAP-026): the provenance panel is
    /// present, inert, offline — and never claims to have verified anything.
    ///
    /// The forbidden-strings assertion is the executable form of DD-033. If a
    /// future change makes the panel say "Verified", this test fails, and it
    /// should: the panel cannot check what it asserts.
    #[test]
    fn ut_pap_036_provenance_panel_is_present_and_non_authoritative() {
        let doc = standalone("<h1>Contract</h1>");
        let out = canonical_html(&doc);

        // Step 1: container (hidden) + filler script, both before `</body>`.
        assert!(
            out.contains("data-papyrus-provenance"),
            "panel container present"
        );
        assert!(
            out.contains("data-papyrus-provenance-script"),
            "filler script present"
        );
        let panel_at = out.find("data-papyrus-provenance").unwrap();
        assert!(
            panel_at < out.rfind("</body>").unwrap(),
            "panel before </body>"
        );
        let container = &out[panel_at..panel_at + 120];
        assert!(
            container.contains("hidden"),
            "container carries the hidden attribute: {container}"
        );
        // `hidden` is a UA style and loses to any author style — including the
        // inline one on this element. Hide with inline `display:none`, or an
        // unpublished copy renders an empty panel (caught in a real browser).
        assert!(
            container.contains("display:none"),
            "container must be hidden by inline display:none, not `hidden` alone: {container}"
        );
        assert!(
            PROVENANCE_SCRIPT.contains("style.display='block'"),
            "the script must flip the inline display, not merely drop the attribute"
        );

        // Step 2: the disclaimer, and the pointer to the independent check.
        assert!(
            out.contains("A document cannot vouch for itself"),
            "disclaimer present"
        );
        assert!(
            out.contains("verify the file with Papyrus"),
            "names the independent check"
        );

        // Step 3: forbidden assertions. The panel may not state a conclusion it
        // has not reached (REQ-PAP-055). Checked over the *injected* markup only,
        // so a document that legitimately uses these words is not implicated.
        let injected = format!("{PROVENANCE_PANEL}{PROVENANCE_SCRIPT}");
        let lower = injected.to_lowercase();
        for word in ["verified", "authentic", "valid"] {
            assert!(!lower.contains(word), "panel must not assert `{word}`");
        }
        for glyph in ["\u{2713}", "\u{2714}", "&check;"] {
            assert!(
                !injected.contains(glyph),
                "panel must show no approving check mark"
            );
        }

        // Step 4: `textContent`, never `innerHTML` — in a tampered document every
        // value the script renders is attacker-controlled.
        assert!(
            PROVENANCE_SCRIPT.contains("textContent"),
            "values set as text"
        );
        assert!(!PROVENANCE_SCRIPT.contains("innerHTML"), "never innerHTML");

        // Step 5: offline and inert.
        assert!(
            !injected.contains("http://") && !injected.contains("https://"),
            "no external URL"
        );
        assert!(!injected.contains("fetch("), "no fetch");
        assert!(!injected.contains("XMLHttpRequest"), "no XHR");

        // Step 6: deterministic, and free of publication-specific *values* — the
        // circularity guard (REQ-PAP-046). These bytes are the input to the
        // content hash, so nothing derived from that hash may appear in them.
        //
        // Note the panel script names the *key* `content_hash` (it reads the
        // proof block at runtime). A key name is not a value. What must never
        // appear is a hash or signature itself, so look for the shape of one:
        // a run of 64+ hex characters. `canonical_html` takes no ledger entry,
        // which is the structural reason this holds.
        assert_eq!(canonical_html(&doc), out, "deterministic");
        assert!(
            longest_hex_run(&out) < 64,
            "canonical rendering must carry no hash or signature value"
        );

        // An unpublished copy carries the panel markup but nothing to reveal it:
        // no proof block means the script returns early and it stays hidden.
        assert!(
            !out.contains(crate::ledger::proof::PROOF_OPEN),
            "unsigned copy has no proof block"
        );
    }

    // CONFORMANCE: REQ-PAP-045 / UT-PAP-036
    // COUNTEREXAMPLE: mail invocation resolves osascript from PATH or
    // interpolates attacker quotes/newlines into AppleScript source.
    #[test]
    fn ut_pap_036_macos_mail_uses_static_osascript_argv() {
        let hostile_subject = "Hello\"\ndo shell script \"id";
        let hostile_path = "/tmp/evil\"\n/file.html";
        let hostile_body = "Body\"\nend tell";

        let (bin, args) = macos_mail_attachment_argv(hostile_subject, hostile_path);
        assert_eq!(bin, "/usr/bin/osascript");
        assert_eq!(args.len(), 5);
        assert_eq!(args[0], "-e");
        assert!(args[1].contains("on run argv"), "{}", args[1]);
        assert!(!args[1].contains("do shell script"), "{}", args[1]);
        assert_eq!(args[2], "--");
        assert_eq!(args[3], hostile_subject);
        assert_eq!(args[4], hostile_path);

        let (dbin, dargs) = macos_mail_draft_argv(hostile_subject, hostile_body);
        assert_eq!(dbin, "/usr/bin/osascript");
        assert_eq!(dargs.len(), 5);
        assert_eq!(dargs[0], "-e");
        assert!(dargs[1].contains("on run argv"), "{}", dargs[1]);
        assert!(!dargs[1].contains("do shell script"), "{}", dargs[1]);
        assert_eq!(dargs[2], "--");
        assert_eq!(dargs[3], hostile_subject);
        assert_eq!(dargs[4], hostile_body);
    }

    // CONFORMANCE: REQ-PAP-473 / UT-PAP-1274
    // COUNTEREXAMPLE: Windows selects `xdg-open` instead of `ShellExecuteExW`, or macOS does not use `/usr/bin/open` to launch `.eml` drafts.
    #[test]
    fn ut_pap_1274_eml_opener_selects_platform_handler() {
        assert_eq!(eml_opener("macos"), Some(EmlOpener::MacOpen));
        assert_eq!(eml_opener("windows"), Some(EmlOpener::WindowsShellExecute));
        assert_eq!(eml_opener("linux"), Some(EmlOpener::XdgOpen));
        assert_eq!(eml_opener("freebsd"), None);
    }
}
