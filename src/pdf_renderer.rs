//! Bounded PDFKit page rendering for Mac-local vision models (DET-PAP-099/100).

use base64::Engine;
use serde::{Deserialize, Serialize};
use std::io::{Read, Write};
#[cfg(target_os = "macos")]
use std::path::Path;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::llm::{FileInput, LlmError};

const PROTOCOL_VERSION: u32 = 1;
const MAX_SOURCE_BYTES: usize = 64 * 1024 * 1024;
const MAX_EDGE: u32 = 1800;
const MAX_AGGREGATE_PIXELS: u64 = 48_000_000;
const MAX_AGGREGATE_PNG_BYTES: usize = 64 * 1024 * 1024;
const MAX_RESPONSE_BYTES: u64 = 92 * 1024 * 1024;
const RENDER_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Serialize)]
struct RenderRequest<'a> {
    protocol_version: u32,
    data_base64: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    start_page: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    end_page: Option<usize>,
}

#[derive(Deserialize)]
struct RenderResponse {
    protocol_version: u32,
    #[serde(default)]
    pages: Vec<RenderedPage>,
    error: Option<String>,
}

#[derive(Deserialize)]
struct RenderedPage {
    number: usize,
    total: usize,
    width: u32,
    height: u32,
    data_base64: String,
}

pub(crate) fn expand_for_local(file: &FileInput) -> Result<Vec<FileInput>, LlmError> {
    if file.mime_type != "application/pdf" {
        return Ok(vec![file.clone()]);
    }
    // Deliberately no cache: derived pages belong only to the provider request
    // that owns this return value. A later turn must cross PDFKit again.
    render_pdf(file)
}

fn render_pdf(file: &FileInput) -> Result<Vec<FileInput>, LlmError> {
    let refuse = |detail: String| {
        LlmError::Protocol(format!(
            "cannot render PDF '{}' ({}): {detail}",
            file.name, file.mime_type
        ))
    };
    if file.bytes.is_empty() || file.bytes.len() > MAX_SOURCE_BYTES {
        return Err(refuse(format!(
            "the source must be nonempty and at most {} MiB",
            MAX_SOURCE_BYTES / 1024 / 1024
        )));
    }
    if let Some(range) = file.page_range {
        if range.start_page == Some(0) || range.end_page == Some(0) {
            return Err(refuse("page numbers must be 1 or greater".into()));
        }
        if let (Some(start), Some(end)) = (range.start_page, range.end_page) {
            if start > end {
                return Err(refuse(format!(
                    "start_page ({start}) must be less than or equal to end_page ({end})"
                )));
            }
        }
    }
    #[cfg(not(target_os = "macos"))]
    return Err(refuse(
        "PDFKit rendering is available only in the Mac application".into(),
    ));

    #[cfg(target_os = "macos")]
    {
        let helper = renderer_path().map_err(|error| refuse(error.to_string()))?;
        render_pdf_with_helper(file, &helper, RENDER_TIMEOUT)
    }
}

#[cfg(target_os = "macos")]
fn render_pdf_with_helper(
    file: &FileInput,
    helper: &Path,
    timeout: Duration,
) -> Result<Vec<FileInput>, LlmError> {
    let refuse = |detail: String| {
        LlmError::Protocol(format!(
            "cannot render PDF '{}' ({}): {detail}",
            file.name, file.mime_type
        ))
    };
    let mut child = Command::new(helper)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| refuse(format!("cannot start {}: {error}", helper.display())))?;

    let stdout = child.stdout.take().expect("piped stdout");
    let stderr = child.stderr.take().expect("piped stderr");
    let stdout_thread = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        stdout
            .take(MAX_RESPONSE_BYTES + 1)
            .read_to_end(&mut bytes)
            .map(|_| bytes)
    });
    let stderr_thread = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        stderr
            .take(64 * 1024)
            .read_to_end(&mut bytes)
            .map(|_| bytes)
    });
    let encoded = base64::engine::general_purpose::STANDARD.encode(file.bytes.as_slice());
    let request = serde_json::to_vec(&RenderRequest {
        protocol_version: PROTOCOL_VERSION,
        data_base64: &encoded,
        start_page: file.page_range.and_then(|r| r.start_page),
        end_page: file.page_range.and_then(|r| r.end_page),
    })
    .map_err(|error| refuse(format!("cannot encode renderer request: {error}")))?;
    child
        .stdin
        .take()
        .expect("piped stdin")
        .write_all(&request)
        .map_err(|error| refuse(format!("cannot send renderer request: {error}")))?;

    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if started.elapsed() < timeout => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(refuse(format!(
                    "renderer timed out after {} milliseconds",
                    timeout.as_millis()
                )));
            }
            Err(error) => return Err(refuse(format!("cannot wait for renderer: {error}"))),
        }
    };
    let stdout = stdout_thread
        .join()
        .map_err(|_| refuse("renderer output reader failed".into()))?
        .map_err(|error| refuse(format!("cannot read renderer output: {error}")))?;
    let stderr = stderr_thread
        .join()
        .map_err(|_| refuse("renderer diagnostic reader failed".into()))?
        .map_err(|error| refuse(format!("cannot read renderer diagnostics: {error}")))?;
    if stdout.len() as u64 > MAX_RESPONSE_BYTES {
        return Err(refuse(
            "renderer response exceeded the bounded output size".into(),
        ));
    }
    if !status.success() {
        let diagnostic = String::from_utf8_lossy(&stderr);
        return Err(refuse(format!(
            "renderer exited unsuccessfully{}",
            if diagnostic.trim().is_empty() {
                String::new()
            } else {
                format!(": {}", diagnostic.trim())
            }
        )));
    }
    parse_response(file, &stdout)
}

#[cfg(any(target_os = "macos", test))]
fn renderer_path_from(
    allow_test_overrides: bool,
    override_path: Option<std::ffi::OsString>,
    current_exe: PathBuf,
) -> PathBuf {
    if allow_test_overrides {
        if let Some(path) = override_path {
            return PathBuf::from(path);
        }
    }
    let mut path = current_exe;
    path.set_file_name("PapyrusPDFRenderer");
    path
}

#[cfg(target_os = "macos")]
fn renderer_path() -> Result<PathBuf, std::io::Error> {
    Ok(renderer_path_from(
        crate::secrets::test_overrides_permitted(),
        std::env::var_os("PAPYRUS_PDF_RENDERER"),
        std::env::current_exe()?,
    ))
}

fn parse_response(file: &FileInput, bytes: &[u8]) -> Result<Vec<FileInput>, LlmError> {
    let refuse = |detail: String| {
        LlmError::Protocol(format!(
            "cannot render PDF '{}' ({}): {detail}",
            file.name, file.mime_type
        ))
    };
    let response: RenderResponse = serde_json::from_slice(bytes)
        .map_err(|error| refuse(format!("renderer returned invalid JSON: {error}")))?;
    if response.protocol_version != PROTOCOL_VERSION {
        return Err(refuse(format!(
            "renderer protocol {} is unsupported",
            response.protocol_version
        )));
    }
    if let Some(error) = response.error.filter(|value| !value.trim().is_empty()) {
        return Err(refuse(error));
    }
    let Some(first) = response.pages.first() else {
        return Err(refuse("renderer returned 0 pages".into()));
    };
    let total = first.total;
    if total == 0 {
        return Err(refuse("renderer returned total pages = 0".into()));
    }
    let expected_start = file.page_range.and_then(|r| r.start_page).unwrap_or(1);
    let expected_end = file.page_range.and_then(|r| r.end_page).unwrap_or(total);
    if expected_start == 0 || expected_start > expected_end || expected_end > total {
        return Err(refuse(format!(
            "requested page range {expected_start}-{expected_end} is outside the PDF's {total} pages"
        )));
    }
    let expected_len = expected_end - expected_start + 1;
    if response.pages.len() != expected_len {
        return Err(refuse(format!(
            "renderer returned {} pages; expected {expected_len} for range {expected_start}–{expected_end} of {total}",
            response.pages.len()
        )));
    }
    let stem = std::path::Path::new(&file.name)
        .file_stem()
        .and_then(|value| value.to_str())
        .filter(|value| !value.is_empty())
        .unwrap_or("document");
    let mut aggregate_pixels = 0_u64;
    let mut aggregate_bytes = 0_usize;
    let mut pages = Vec::with_capacity(expected_len);
    for (index, page) in response.pages.into_iter().enumerate() {
        let expected = expected_start + index;
        if page.number != expected || page.total != total {
            return Err(refuse(format!(
                "renderer returned inconsistent page metadata at position {expected}"
            )));
        }
        if page.width == 0 || page.height == 0 || page.width > MAX_EDGE || page.height > MAX_EDGE {
            return Err(refuse(format!("page {expected} has invalid dimensions")));
        }
        aggregate_pixels = aggregate_pixels
            .checked_add(u64::from(page.width) * u64::from(page.height))
            .ok_or_else(|| refuse("page pixel count overflowed".into()))?;
        if aggregate_pixels > MAX_AGGREGATE_PIXELS {
            return Err(refuse(format!(
                "aggregate rendered pixels exceed the 48-megapixel single-call limit (PDF has {total} pages; use start_page and end_page to read in page ranges)"
            )));
        }
        let png = base64::engine::general_purpose::STANDARD
            .decode(page.data_base64)
            .map_err(|error| refuse(format!("page {expected} is not valid base64: {error}")))?;
        if !png.starts_with(b"\x89PNG\r\n\x1a\n") {
            return Err(refuse(format!("page {expected} is not a PNG image")));
        }
        aggregate_bytes = aggregate_bytes
            .checked_add(png.len())
            .ok_or_else(|| refuse("page output size overflowed".into()))?;
        if aggregate_bytes > MAX_AGGREGATE_PNG_BYTES {
            return Err(refuse(format!(
                "aggregate PNG output exceeds the 64 MiB single-call limit (PDF has {total} pages; use start_page and end_page to read in page ranges)"
            )));
        }
        pages.push(FileInput {
            name: format!("{stem}-page-{expected}-of-{total}.png"),
            mime_type: "image/png".into(),
            bytes: Arc::new(png),
            page_range: None,
        });
    }
    Ok(pages)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use image::GenericImageView;
    use serde_json::json;
    #[cfg(target_os = "macos")]
    use std::os::unix::fs::PermissionsExt;

    fn pdf() -> FileInput {
        FileInput {
            name: "Quarterly Review.pdf".into(),
            mime_type: "application/pdf".into(),
            bytes: Arc::new(b"%PDF fixture".to_vec()),
            page_range: None,
        }
    }

    fn png(marker: u8) -> String {
        base64::engine::general_purpose::STANDARD.encode([
            b'\x89', b'P', b'N', b'G', b'\r', b'\n', b'\x1a', b'\n', marker,
        ])
    }

    /// CONFORMANCE: REQ-PAP-127 / UT-PAP-626
    /// COUNTEREXAMPLE: page metadata is reordered or one bad page leaks a partial vector.
    #[test]
    fn ut_pap_624_response_is_field_complete_ordered_and_atomic() {
        let valid = serde_json::to_vec(&json!({
            "protocol_version": 1,
            "pages": [
                {"number": 1, "total": 2, "width": 17, "height": 19, "data_base64": png(1)},
                {"number": 2, "total": 2, "width": 23, "height": 29, "data_base64": png(2)}
            ]
        }))
        .unwrap();
        let pages = parse_response(&pdf(), &valid).unwrap();
        assert_eq!(pages.len(), 2);
        assert_eq!(pages[0].name, "Quarterly Review-page-1-of-2.png");
        assert_eq!(pages[1].name, "Quarterly Review-page-2-of-2.png");
        assert_eq!(pages[0].mime_type, "image/png");
        assert_eq!(pages[0].bytes.last(), Some(&1));
        assert_eq!(pages[1].bytes.last(), Some(&2));

        for invalid in [
            json!({"protocol_version": 2, "pages": []}),
            json!({"protocol_version": 1, "pages": []}),
            json!({"protocol_version": 1, "error": "locked", "pages": []}),
            json!({"protocol_version": 1, "pages": [{"number": 2, "total": 1, "width": 1, "height": 1, "data_base64": png(1)}]}),
            json!({"protocol_version": 1, "pages": [{"number": 1, "total": 1, "width": 1801, "height": 1, "data_base64": png(1)}]}),
            json!({"protocol_version": 1, "pages": [{"number": 1, "total": 1, "width": 1, "height": 1, "data_base64": "aGVsbG8="}]}),
        ] {
            let error = parse_response(&pdf(), &serde_json::to_vec(&invalid).unwrap()).unwrap_err();
            let text = error.to_string();
            assert!(text.contains("Quarterly Review.pdf") && text.contains("application/pdf"));
        }

        for invalid in [
            b"not json".to_vec(),
            serde_json::to_vec(&json!({"protocol_version": 1, "pages": [{"number": 1, "total": 1, "width": 1, "height": 1, "data_base64": "%%%"}]})).unwrap(),
            serde_json::to_vec(&json!({"protocol_version": 1, "pages": [{"number": 1, "total": 2, "width": 1, "height": 1, "data_base64": png(1)}, {"number": 1, "total": 2, "width": 1, "height": 1, "data_base64": png(2)}]})).unwrap(),
            serde_json::to_vec(&json!({"protocol_version": 1, "pages": [{"number": 1, "total": 1, "width": 0, "height": 1, "data_base64": png(1)}]})).unwrap(),
        ] {
            let error = parse_response(&pdf(), &invalid).unwrap_err().to_string();
            assert!(error.contains("Quarterly Review.pdf") && error.contains("application/pdf"));
        }

        // CONFORMANCE: REQ-PAP-127 / UT-PAP-624
        // COUNTEREXAMPLE: a >8-page PDF is rejected by a hardcoded 8-page ceiling, or partial `start_page`/`end_page` range loses its page numbers or full total.
        let twelve_pages = (1..=12)
            .map(|number| json!({"number": number, "total": 12, "width": 1, "height": 1, "data_base64": png(number as u8)}))
            .collect::<Vec<_>>();
        let parsed_twelve = parse_response(
            &pdf(),
            &serde_json::to_vec(&json!({"protocol_version": 1, "pages": twelve_pages})).unwrap(),
        )
        .unwrap();
        assert_eq!(parsed_twelve.len(), 12);
        assert_eq!(parsed_twelve[11].name, "Quarterly Review-page-12-of-12.png");

        let mut ranged = pdf();
        ranged.page_range = Some(crate::llm::PdfPageRange {
            start_page: Some(3),
            end_page: Some(5),
        });
        let partial_pages = (3..=5)
            .map(|number| json!({"number": number, "total": 12, "width": 1, "height": 1, "data_base64": png(number as u8)}))
            .collect::<Vec<_>>();
        let parsed_range = parse_response(
            &ranged,
            &serde_json::to_vec(&json!({"protocol_version": 1, "pages": partial_pages})).unwrap(),
        )
        .unwrap();
        assert_eq!(parsed_range.len(), 3);
        assert_eq!(parsed_range[0].name, "Quarterly Review-page-3-of-12.png");
        assert_eq!(parsed_range[2].name, "Quarterly Review-page-5-of-12.png");
        assert!(parse_response(
            &ranged,
            &serde_json::to_vec(&json!({"protocol_version": 1, "pages": [
                {"number": 1, "total": 12, "width": 1, "height": 1, "data_base64": png(1)},
                {"number": 2, "total": 12, "width": 1, "height": 1, "data_base64": png(2)},
                {"number": 3, "total": 12, "width": 1, "height": 1, "data_base64": png(3)},
            ]}))
            .unwrap(),
        )
        .is_err());

        let mut invalid_range = pdf();
        invalid_range.page_range = Some(crate::llm::PdfPageRange {
            start_page: Some(5),
            end_page: Some(3),
        });
        assert!(render_pdf(&invalid_range)
            .unwrap_err()
            .to_string()
            .contains("start_page"));

        let too_many_pixels = (1..=16)
            .map(|number| json!({"number": number, "total": 16, "width": 1800, "height": 1800, "data_base64": png(number as u8)}))
            .collect::<Vec<_>>();
        let pixel_err = parse_response(
            &pdf(),
            &serde_json::to_vec(&json!({"protocol_version": 1, "pages": too_many_pixels})).unwrap(),
        )
        .unwrap_err()
        .to_string();
        assert!(pixel_err.contains("48-megapixel") && pixel_err.contains("start_page"));
    }

    /// CONFORMANCE: REQ-PAP-127 / UT-PAP-624
    /// COUNTEREXAMPLE: page buffers remain owned after the request scope, the
    /// same PDF reuses a cached result, or the renderer writes a page file.
    #[cfg(target_os = "macos")]
    #[test]
    fn ut_pap_626_rendered_pages_are_request_scoped_and_uncached() {
        let work = tempfile::tempdir().unwrap();
        let helper = work.path().join("renderer");
        let response = serde_json::to_string(&json!({
            "protocol_version": 1,
            "pages": [
                {"number": 1, "total": 1, "width": 17, "height": 19, "data_base64": png(7)}
            ]
        }))
        .unwrap();
        crate::library_fs::write(
            &helper,
            format!(
                "#!/bin/sh\nprintf x >> \"$0.count\"\ncat >/dev/null\nprintf '%s' '{}'\n",
                response
            ),
        )
        .unwrap();
        let mut permissions = crate::library_fs::metadata(&helper).unwrap().permissions();
        permissions.set_mode(0o755);
        crate::library_fs::set_permissions(&helper, permissions).unwrap();

        let first_page = {
            let pages = render_pdf_with_helper(&pdf(), &helper, Duration::from_secs(1)).unwrap();
            assert_eq!(pages.len(), 1);
            Arc::downgrade(&pages[0].bytes)
        };
        assert!(
            first_page.upgrade().is_none(),
            "the request scope must release its rendered page buffer"
        );

        let second = render_pdf_with_helper(&pdf(), &helper, Duration::from_secs(1)).unwrap();
        assert_eq!(second.len(), 1);
        assert_eq!(second[0].bytes.last(), Some(&7));
        assert_eq!(
            crate::library_fs::read(helper.with_extension("count")).unwrap(),
            b"xx",
            "the same PDF must invoke the renderer again"
        );
        let derived_files = crate::library_fs::read_dir(work.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name.ends_with(".png") || name.contains("-page-"))
            .collect::<Vec<_>>();
        assert!(
            derived_files.is_empty(),
            "renderer workspace must contain no derived page file: {derived_files:?}"
        );
    }

    /// CONFORMANCE: REQ-PAP-127 / UT-PAP-625
    /// COUNTEREXAMPLE: a missing, crashed, or hung PDFKit helper strands the
    /// turn, hides its diagnostic, or leaves a partial page result.
    #[cfg(target_os = "macos")]
    #[test]
    fn ut_pap_625_renderer_process_failures_are_bounded_and_actionable() {
        let work = tempfile::tempdir().unwrap();
        let missing = work.path().join("missing-renderer");
        let error = render_pdf_with_helper(&pdf(), &missing, Duration::from_millis(50))
            .unwrap_err()
            .to_string();
        assert!(error.contains("Quarterly Review.pdf") && error.contains("cannot start"));

        let crashed = work.path().join("crashed-renderer");
        crate::library_fs::write(&crashed, "#!/bin/sh\necho renderer-exploded >&2\nexit 7\n")
            .unwrap();
        crate::library_fs::set_permissions(
            &crashed,
            crate::library_fs::Permissions::from_mode(0o700),
        )
        .unwrap();
        let error = render_pdf_with_helper(&pdf(), &crashed, Duration::from_secs(1))
            .unwrap_err()
            .to_string();
        assert!(error.contains("exited unsuccessfully") && error.contains("renderer-exploded"));

        let hung = work.path().join("hung-renderer");
        crate::library_fs::write(&hung, "#!/bin/sh\nwhile :; do :; done\n").unwrap();
        crate::library_fs::set_permissions(&hung, crate::library_fs::Permissions::from_mode(0o700))
            .unwrap();
        let started = Instant::now();
        let error = render_pdf_with_helper(&pdf(), &hung, Duration::from_millis(50))
            .unwrap_err()
            .to_string();
        assert!(error.contains("timed out after 50 milliseconds"));
        assert!(started.elapsed() < Duration::from_secs(1));
    }

    /// CONFORMANCE: REQ-PAP-127 / UT-PAP-624
    /// COUNTEREXAMPLE: Papyrus advertises PDF locally but the Dev/release
    /// bundle omits, fails to link, or fails to sign the PDFKit executable.
    #[test]
    fn ut_pap_624_mac_bundle_owns_the_pdfkit_renderer() {
        let dev = include_str!("../scripts/build-macos-dev.sh");
        let package = include_str!("../scripts/package-macos.sh");
        let qualification = include_str!("../scripts/test-macos-package.sh");
        let swift = include_str!("../packaging/macos/PapyrusPDFRenderer.swift");
        for script in [dev, package] {
            assert!(script.contains("packaging/macos/PapyrusPDFRenderer.swift"));
            assert!(script.contains("-framework PDFKit"));
            assert!(script.contains("$macos/PapyrusPDFRenderer"));
        }
        assert!(package.contains(
            "codesign --force --timestamp --options runtime --sign \"$sign_identity\" \"$macos/PapyrusPDFRenderer\""
        ));
        for contract in [
            "test -x",
            "lipo -archs",
            "otool -L",
            "codesign --verify --strict",
        ] {
            assert!(
                qualification.contains(contract) && qualification.contains("PapyrusPDFRenderer")
            );
        }
        for bound in [
            "maxSourceBytes = 64 * 1024 * 1024",
            "maxEdge: CGFloat = 1800",
            "maxScale: CGFloat = 2",
            "maxAggregatePixels = 48_000_000",
            "maxAggregatePNGBytes = 64 * 1024 * 1024",
        ] {
            assert!(swift.contains(bound), "missing helper bound: {bound}");
        }
        assert!(
            !swift.contains("maxPages"),
            "fixed page ceiling must remain removed"
        );
    }

    /// Issue #1654: the PDF tests run `PapyrusPDFRenderer` from
    /// `PAPYRUS_PDF_RENDERER` or from beside the test binary. The gate's
    /// runner sets the variable; a plain `cargo test` has neither. Keep what
    /// someone staged, otherwise build the helper from the current Swift
    /// source, record its digest beside it, and place both atomically.
    #[cfg(target_os = "macos")]
    pub(crate) fn pdf_renderer_beside_test_binary() {
        use sha2::Digest;
        if std::env::var_os("PAPYRUS_PDF_RENDERER").is_some() {
            return;
        }
        let source = std::fs::read("packaging/macos/PapyrusPDFRenderer.swift")
            .expect("run from the repository root, as cargo test does");
        let digest: String = sha2::Sha256::digest(&source)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        let dir = std::env::current_exe()
            .unwrap()
            .parent()
            .unwrap()
            .to_path_buf();
        let helper = dir.join("PapyrusPDFRenderer");
        let marker = dir.join("PapyrusPDFRenderer.source-sha256");
        match std::fs::read_to_string(&marker) {
            Ok(recorded) if recorded == digest && helper.is_file() => return,
            Err(_) if helper.is_file() => return,
            _ => {}
        }
        let work = tempfile::tempdir_in(&dir).unwrap();
        let arch = match std::env::consts::ARCH {
            "aarch64" => "arm64",
            other => other,
        };
        let built = work.path().join("PapyrusPDFRenderer");
        let status = std::process::Command::new("xcrun")
            .env("CLANG_MODULE_CACHE_PATH", work.path().join("clang-cache"))
            .env("SWIFT_MODULE_CACHE_PATH", work.path().join("swift-cache"))
            .args(["swiftc", "-parse-as-library", "-target"])
            .arg(format!("{arch}-apple-macos13.0"))
            .args(["-framework", "AppKit", "-framework", "PDFKit"])
            .arg("packaging/macos/PapyrusPDFRenderer.swift")
            .arg("-o")
            .arg(&built)
            .status()
            .expect("xcrun swiftc builds the PDF renderer");
        assert!(
            status.success(),
            "building PapyrusPDFRenderer failed: {status}"
        );
        std::fs::rename(&built, &helper).unwrap();
        let recorded = work.path().join("marker");
        std::fs::write(&recorded, &digest).unwrap();
        std::fs::rename(&recorded, &marker).unwrap();
    }

    pub(crate) fn three_page_pdf() -> Vec<u8> {
        let objects = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R 5 0 R 7 0 R] /Count 3 >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Contents 4 0 R >>".to_string(),
            "<< /Length 24 >>\nstream\n1 0 0 rg 0 0 100 100 re f\nendstream".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 120 100] /Contents 6 0 R >>".to_string(),
            "<< /Length 24 >>\nstream\n0 1 0 rg 0 0 120 100 re f\nendstream".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 120] /Contents 8 0 R >>".to_string(),
            "<< /Length 24 >>\nstream\n0 0 1 rg 0 0 100 120 re f\nendstream".to_string(),
        ];
        let mut pdf = b"%PDF-1.4\n".to_vec();
        let mut offsets = vec![0_usize];
        for (index, object) in objects.iter().enumerate() {
            offsets.push(pdf.len());
            pdf.extend_from_slice(format!("{} 0 obj\n{}\nendobj\n", index + 1, object).as_bytes());
        }
        let xref = pdf.len();
        pdf.extend_from_slice(
            format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes(),
        );
        for offset in offsets.iter().skip(1) {
            pdf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
        }
        pdf.extend_from_slice(
            format!(
                "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
                objects.len() + 1
            )
            .as_bytes(),
        );
        pdf
    }

    /// CONFORMANCE: REQ-PAP-127 / IT-PAP-256
    /// COUNTEREXAMPLE: the real PDFKit boundary drops/reorders a page, retains
    /// its buffers or files after the request, reuses a cache, leaks a partial
    /// result after refusal, or cannot recover for the next document.
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "run through scripts/test-macos-pdf-renderer.sh"]
    fn it_pap_256_real_pdfkit_output_is_released_and_recreated() {
        let real_helper = renderer_path().expect("integration runner supplies the PDFKit helper");
        let work = tempfile::tempdir().unwrap();
        let helper = work.path().join("counted-renderer");
        std::os::unix::fs::symlink(&real_helper, helper.with_extension("real")).unwrap();
        crate::library_fs::write(
            &helper,
            "#!/bin/sh\nprintf x >> \"$0.count\"\nexec \"$0.real\"\n",
        )
        .unwrap();
        let mut permissions = crate::library_fs::metadata(&helper).unwrap().permissions();
        permissions.set_mode(0o755);
        crate::library_fs::set_permissions(&helper, permissions).unwrap();

        let valid = FileInput {
            name: "traffic-lights.pdf".into(),
            mime_type: "application/pdf".into(),
            bytes: Arc::new(three_page_pdf()),
            page_range: None,
        };
        let pages = render_pdf_with_helper(&valid, &helper, RENDER_TIMEOUT)
            .expect("real PDFKit helper renders the fixture");
        assert_eq!(pages.len(), 3);
        assert_eq!(pages[0].name, "traffic-lights-page-1-of-3.png");
        assert_eq!(pages[1].name, "traffic-lights-page-2-of-3.png");
        assert_eq!(pages[2].name, "traffic-lights-page-3-of-3.png");
        let dimensions: Vec<_> = pages
            .iter()
            .map(|page| image::load_from_memory(&page.bytes).unwrap().dimensions())
            .collect();
        assert_eq!(dimensions, [(200, 200), (240, 200), (200, 240)]);
        let released_pages = pages
            .iter()
            .map(|page| Arc::downgrade(&page.bytes))
            .collect::<Vec<_>>();
        drop(pages);
        assert!(
            released_pages.iter().all(|page| page.upgrade().is_none()),
            "ending the first request must release every rendered page buffer"
        );

        let malformed = FileInput {
            name: "broken.pdf".into(),
            mime_type: "application/pdf".into(),
            bytes: Arc::new(b"%PDF broken".to_vec()),
            page_range: None,
        };
        let error = render_pdf_with_helper(&malformed, &helper, RENDER_TIMEOUT)
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("broken.pdf") && error.contains("PDFKit"),
            "{error}"
        );
        assert_eq!(
            render_pdf_with_helper(&valid, &helper, RENDER_TIMEOUT)
                .unwrap()
                .len(),
            3,
            "refusal must not poison recovery"
        );
        assert_eq!(
            crate::library_fs::read(helper.with_extension("count")).unwrap(),
            b"xxx",
            "valid, malformed, and repeated requests each start PDFKit"
        );
        let derived_files = crate::library_fs::read_dir(work.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name.ends_with(".png") || name.contains("-page-"))
            .collect::<Vec<_>>();
        assert!(
            derived_files.is_empty(),
            "real helper workspace must contain no derived page file: {derived_files:?}"
        );
    }

    #[test]
    fn ut_pap_886_pdf_renderer_override_requires_test_overrides_permission() {
        // CONFORMANCE: REQ-PAP-064 / UT-PAP-624
        // COUNTEREXAMPLE: an unguarded release binary honors PAPYRUS_PDF_RENDERER
        // from ambient environment instead of the bundled sibling binary.
        let exe = PathBuf::from("/Applications/Papyrus.app/Contents/MacOS/PapyrusServer");
        let override_path = Some(std::ffi::OsString::from("/tmp/evil-pdf-renderer"));
        assert_eq!(
            renderer_path_from(false, override_path.clone(), exe.clone()),
            PathBuf::from("/Applications/Papyrus.app/Contents/MacOS/PapyrusPDFRenderer")
        );
        assert_eq!(
            renderer_path_from(true, override_path, exe),
            PathBuf::from("/tmp/evil-pdf-renderer")
        );
    }
}
