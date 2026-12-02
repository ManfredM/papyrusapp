//! Single-pass Agent Plugins placeholder expansion.

const PLUGIN_ROOT: &str = "${PLUGIN_ROOT}";
const PLUGIN_DATA: &str = "${PLUGIN_DATA}";

/// Replace the two standard placeholders while scanning only the original
/// input. Replacement text is appended verbatim and is never scanned again.
pub fn expand_once(input: &str, plugin_root: &str, plugin_data: &str) -> String {
    let mut output = String::with_capacity(input.len());
    let mut cursor = 0;
    while cursor < input.len() {
        let tail = &input[cursor..];
        let root_at = tail.find(PLUGIN_ROOT);
        let data_at = tail.find(PLUGIN_DATA);
        let next = match (root_at, data_at) {
            (Some(root), Some(data)) if root <= data => Some((root, PLUGIN_ROOT, plugin_root)),
            (Some(_), Some(data)) => Some((data, PLUGIN_DATA, plugin_data)),
            (Some(root), None) => Some((root, PLUGIN_ROOT, plugin_root)),
            (None, Some(data)) => Some((data, PLUGIN_DATA, plugin_data)),
            (None, None) => None,
        };
        let Some((offset, placeholder, replacement)) = next else {
            output.push_str(tail);
            break;
        };
        output.push_str(&tail[..offset]);
        output.push_str(replacement);
        cursor += offset + placeholder.len();
    }
    output
}
