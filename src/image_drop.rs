//! Direct canvas image-drop validation and insertion (DET-PAP-188).

use crate::tools::EditOp;

pub const MAX_DROP_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug, PartialEq, Eq)]
pub enum DropError {
    Empty,
    TooLarge,
    Unsupported,
    Mismatch,
    Unreadable,
    UnsafeSvg,
    Position,
}

impl DropError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::Empty => "image_drop_empty",
            Self::TooLarge => "image_drop_too_large",
            Self::Unsupported => "image_drop_unsupported",
            Self::Mismatch => "image_drop_mismatch",
            Self::Unreadable => "image_drop_unreadable",
            Self::UnsafeSvg => "image_drop_unsafe_svg",
            Self::Position => "image_drop_position",
        }
    }

    pub fn message(&self) -> &'static str {
        match self {
            Self::Empty => "the dropped image is empty",
            Self::TooLarge => "the dropped image is larger than 16 MiB",
            Self::Unsupported => "drop a PNG, JPEG, GIF, WebP, or SVG image",
            Self::Mismatch => "the image name, declared type, and file bytes do not agree",
            Self::Unreadable => "Papyrus could not read the dropped image",
            Self::UnsafeSvg => "the SVG contains active content or an external reference",
            Self::Position => "the indicated insertion position is no longer available",
        }
    }
}

fn declared_type(filename: &str, media_type: &str) -> Result<&'static str, DropError> {
    let extension = filename
        .rsplit('.')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    match (extension.as_str(), media_type.to_ascii_lowercase().as_str()) {
        ("png", "image/png") => Ok("image/png"),
        ("jpg" | "jpeg", "image/jpeg") => Ok("image/jpeg"),
        ("gif", "image/gif") => Ok("image/gif"),
        ("webp", "image/webp") => Ok("image/webp"),
        ("svg", "image/svg+xml") => Ok("image/svg+xml"),
        ("png" | "jpg" | "jpeg" | "gif" | "webp" | "svg", _) => Err(DropError::Mismatch),
        _ => Err(DropError::Unsupported),
    }
}

pub fn apply(
    body: &str,
    filename: &str,
    media_type: &str,
    bytes: &[u8],
    alt: &str,
    anchor_id: Option<&str>,
    position: &str,
) -> Result<String, DropError> {
    if bytes.is_empty() {
        return Err(DropError::Empty);
    }
    if bytes.len() > MAX_DROP_BYTES {
        return Err(DropError::TooLarge);
    }
    let declared = declared_type(filename, media_type)?;
    let detected = crate::doc_images::source_media_type(bytes).ok_or(DropError::Unreadable)?;
    if declared != detected {
        return Err(DropError::Mismatch);
    }
    let prepared =
        crate::doc_images::prepare_for_embedding(bytes).map_err(|error| match error {
            crate::doc_images::PrepareError::UnsafeSvg(_) => DropError::UnsafeSvg,
            crate::doc_images::PrepareError::Undecodable(_) => DropError::Unreadable,
        })?;
    let fragment = crate::doc_images::img_fragment(&prepared, alt);
    let annotated = crate::tools::annotate(body);
    let op = match (anchor_id, position) {
        (None, "append") => EditOp::AppendDocument { html: fragment },
        (Some(id), "before" | "after") => {
            let matches = crate::tools::outline(&annotated)
                .into_iter()
                .filter(|item| item.id == id)
                .count();
            if matches != 1 {
                return Err(DropError::Position);
            }
            if position == "before" {
                EditOp::InsertBefore {
                    id: id.into(),
                    html: fragment,
                }
            } else {
                EditOp::InsertAfter {
                    id: id.into(),
                    html: fragment,
                }
            }
        }
        _ => return Err(DropError::Position),
    };
    crate::tools::apply(&annotated, &op, true)
        .map(|html| crate::tools::strip(&html))
        .map_err(|_| DropError::Position)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png() -> Vec<u8> {
        let image = image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
            1,
            1,
            image::Rgb([12, 34, 56]),
        ));
        let mut out = std::io::Cursor::new(Vec::new());
        image.write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    #[test]
    fn ut_pap_235_validates_and_inserts_without_residue() {
        // CONFORMANCE: REQ-PAP-208 / UT-PAP-235
        // COUNTEREXAMPLE: metadata can overrule the bytes, an unsafe image or
        // stale anchor mutates content, or insertion moves unrelated siblings.
        let bytes = png();
        let body = "<h1>First</h1><p>Second</p>";
        let before = apply(
            body,
            "photo.png",
            "image/png",
            &bytes,
            "A <photo>",
            Some("p2"),
            "before",
        )
        .unwrap();
        let before_visible = crate::tools::strip_anchors(&before);
        assert!(before_visible.starts_with("<h1>First</h1><img src=\"data:image/png;base64,"));
        assert!(before_visible.contains("alt=\"A &lt;photo&gt;\"><p>Second</p>"));
        assert!(!before.contains("data-pid") && !before.contains("photo.png"));
        let after = apply(
            body,
            "photo.png",
            "image/png",
            &bytes,
            "Photo",
            Some("p1"),
            "after",
        )
        .unwrap();
        let after_visible = crate::tools::strip_anchors(&after);
        assert!(after_visible.starts_with("<h1>First</h1><img src=\"data:image/png;base64,"));
        assert!(after_visible.ends_with("<p>Second</p>"));
        let end = apply(
            body,
            "photo.png",
            "image/png",
            &bytes,
            "Photo",
            None,
            "append",
        )
        .unwrap();
        assert!(crate::tools::strip_anchors(&end).starts_with(body));
        assert_eq!(end.matches("<img ").count(), 1);

        for (filename, media, payload, anchor, position, expected) in [
            (
                "photo.txt",
                "image/png",
                bytes.as_slice(),
                Some("p1"),
                "after",
                DropError::Unsupported,
            ),
            (
                "photo.jpg",
                "image/jpeg",
                bytes.as_slice(),
                Some("p1"),
                "after",
                DropError::Mismatch,
            ),
            (
                "photo.png",
                "image/png",
                &[][..],
                Some("p1"),
                "after",
                DropError::Empty,
            ),
            (
                "photo.png",
                "image/png",
                bytes.as_slice(),
                Some("missing"),
                "after",
                DropError::Position,
            ),
            (
                "photo.png",
                "image/png",
                bytes.as_slice(),
                Some("p1"),
                "append",
                DropError::Position,
            ),
        ] {
            assert_eq!(
                apply(body, filename, media, payload, "Photo", anchor, position),
                Err(expected)
            );
        }
        let unsafe_svg =
            br#"<svg xmlns="http://www.w3.org/2000/svg"><script>alert(1)</script></svg>"#;
        assert_eq!(
            apply(
                body,
                "bad.svg",
                "image/svg+xml",
                unsafe_svg,
                "Bad",
                None,
                "append"
            ),
            Err(DropError::UnsafeSvg)
        );
        let external_svg = br#"<svg xmlns="http://www.w3.org/2000/svg"><image href="file:///tmp/private.png"/></svg>"#;
        assert_eq!(
            apply(
                body,
                "bad.svg",
                "image/svg+xml",
                external_svg,
                "Bad",
                None,
                "append"
            ),
            Err(DropError::UnsafeSvg)
        );
        let safe_svg = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 2 1"><path d="M0 0h2v1H0z"/></svg>"#;
        let vector = apply(
            body,
            "shape.svg",
            "image/svg+xml",
            safe_svg,
            "Shape",
            None,
            "append",
        )
        .unwrap();
        assert!(vector.contains("src=\"data:image/svg+xml;base64,"));
        let ambiguous = "<p data-pid=\"same\">A</p><p data-pid=\"same\">B</p>";
        assert_eq!(
            apply(
                ambiguous,
                "photo.png",
                "image/png",
                &bytes,
                "Photo",
                Some("same"),
                "after"
            ),
            Err(DropError::Position)
        );
        let huge = vec![0_u8; MAX_DROP_BYTES + 1];
        assert_eq!(
            apply(body, "huge.png", "image/png", &huge, "Huge", None, "append"),
            Err(DropError::TooLarge)
        );
    }
}
