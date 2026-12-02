//! Transient edit identities: preserve live targets and never recycle deleted ones.
use super::*;

/// Re-annotate: give ids to any new elements without disturbing existing ones.
///
/// DET-PAP-138: anchoring rides along here rather than at each call site,
/// because this is the funnel every mutating edit already passes through — so
/// no edit path can reach the store having produced an element with no durable
/// identity, and there is exactly one place that decides.
pub(super) fn reannotate(body: &str) -> String {
    // REQ-PAP-020 / DET-PAP-018: the largest surviving number is not an
    // allocation watermark. A deleted child's id must never target new text.
    let annotated = rewrite_str(
        body,
        RewriteStrSettings::new().append_element_content_handler(element!(
            "*:not([data-pid])",
            |el: &mut Element| {
                let mut bytes = [0u8; 16];
                getrandom::fill(&mut bytes).expect("OS randomness");
                let fresh = format!(
                    "p_{}",
                    bytes.iter().map(|b| format!("{b:02x}")).collect::<String>()
                );
                el.set_attribute(PID_ATTR, &fresh)
                    .expect("set_attribute cannot fail for a valid name");
                Ok(())
            }
        )),
    )
    .unwrap_or_else(|_| body.to_string());
    anchor(&annotated)
}

pub(super) fn carry_replacement_id(fragment: &str, id: &str) -> String {
    let first = RefCell::new(true);
    rewrite_str(
        &strip(fragment),
        RewriteStrSettings::new().append_element_content_handler(element!(
            "*",
            |el: &mut Element| {
                if first.replace(false) {
                    el.set_attribute(PID_ATTR, id)
                        .expect("valid attribute name");
                }
                Ok(())
            }
        )),
    )
    .unwrap_or_else(|_| fragment.to_string())
}
