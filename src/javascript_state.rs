//! Deterministic authored-JavaScript document-state compliance (DET-PAP-162).

use std::cell::RefCell;
use std::rc::Rc;

use lol_html::html_content::Element;
use lol_html::{element, rewrite_str, text, RewriteStrSettings};

use crate::tools::STATE_ATTR;

fn is_executable_script_element(element: &Element<'_, '_>) -> bool {
    if !element.tag_name().eq_ignore_ascii_case("script")
        || element.has_attribute(STATE_ATTR)
        || element.get_attribute("src").is_some()
    {
        return false;
    }
    let Some(kind) = element.get_attribute("type") else {
        return true;
    };
    matches!(
        kind.split(';')
            .next()
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase()
            .as_str(),
        "" | "module"
            | "text/javascript"
            | "application/javascript"
            | "text/ecmascript"
            | "application/ecmascript"
    )
}

/// DET-PAP-162 (DD-130): mask JavaScript literals/comments while retaining
/// executable punctuation and template-expression code. This is deliberately
/// a small lexical pass rather than a semantic JavaScript interpreter: the
/// authored state contract has one narrow syntax precisely so Papyrus can
/// decide compliance deterministically at the editing boundary.
fn javascript_code_mask(source: &str) -> Vec<u8> {
    fn regex_can_start(mask: &[u8], before: usize) -> bool {
        let Some(previous) = mask[..before]
            .iter()
            .rev()
            .copied()
            .find(|byte| !byte.is_ascii_whitespace())
        else {
            return true;
        };
        matches!(
            previous,
            b'(' | b'['
                | b'{'
                | b','
                | b';'
                | b':'
                | b'='
                | b'!'
                | b'?'
                | b'&'
                | b'|'
                | b'+'
                | b'-'
                | b'*'
                | b'%'
                | b'^'
                | b'~'
                | b'<'
                | b'>'
        )
    }

    fn mask_quoted(bytes: &[u8], mask: &mut [u8], cursor: &mut usize, quote: u8) {
        mask[*cursor] = b'#';
        *cursor += 1;
        while *cursor < bytes.len() {
            if bytes[*cursor] == b'\\' {
                *cursor = (*cursor + 2).min(bytes.len());
            } else {
                let closing = bytes[*cursor] == quote;
                *cursor += 1;
                if closing {
                    return;
                }
            }
        }
    }

    fn mask_regex(bytes: &[u8], mask: &mut [u8], cursor: &mut usize) {
        mask[*cursor] = b'#';
        *cursor += 1;
        let mut character_class = false;
        while *cursor < bytes.len() {
            match bytes[*cursor] {
                b'\\' => *cursor = (*cursor + 2).min(bytes.len()),
                b'[' => {
                    character_class = true;
                    *cursor += 1;
                }
                b']' => {
                    character_class = false;
                    *cursor += 1;
                }
                b'/' if !character_class => {
                    *cursor += 1;
                    while *cursor < bytes.len() && bytes[*cursor].is_ascii_alphabetic() {
                        *cursor += 1;
                    }
                    return;
                }
                _ => *cursor += 1,
            }
        }
    }

    fn scan_template(bytes: &[u8], mask: &mut [u8], cursor: &mut usize) {
        mask[*cursor] = b'#';
        *cursor += 1;
        while *cursor < bytes.len() {
            if bytes[*cursor] == b'\\' {
                *cursor = (*cursor + 2).min(bytes.len());
            } else if bytes[*cursor] == b'`' {
                *cursor += 1;
                return;
            } else if bytes[*cursor] == b'$' && bytes.get(*cursor + 1).copied() == Some(b'{') {
                *cursor += 1;
                mask[*cursor] = b'{';
                *cursor += 1;
                scan_code(bytes, mask, cursor, true);
            } else {
                *cursor += 1;
            }
        }
    }

    fn scan_code(bytes: &[u8], mask: &mut [u8], cursor: &mut usize, template: bool) {
        let mut braces = 0usize;
        while *cursor < bytes.len() {
            let byte = bytes[*cursor];
            if template && byte == b'}' && braces == 0 {
                mask[*cursor] = byte;
                *cursor += 1;
                return;
            }
            match byte {
                b'\'' | b'"' => mask_quoted(bytes, mask, cursor, byte),
                b'`' => scan_template(bytes, mask, cursor),
                b'/' if bytes.get(*cursor + 1).copied() == Some(b'/') => {
                    *cursor += 2;
                    while *cursor < bytes.len() && !matches!(bytes[*cursor], b'\n' | b'\r') {
                        *cursor += 1;
                    }
                }
                b'/' if bytes.get(*cursor + 1).copied() == Some(b'*') => {
                    *cursor += 2;
                    while *cursor + 1 < bytes.len()
                        && !(bytes[*cursor] == b'*' && bytes[*cursor + 1] == b'/')
                    {
                        *cursor += 1;
                    }
                    *cursor = (*cursor + 2).min(bytes.len());
                }
                b'/' if regex_can_start(mask, *cursor) => mask_regex(bytes, mask, cursor),
                b'{' => {
                    braces += 1;
                    mask[*cursor] = byte;
                    *cursor += 1;
                }
                b'}' => {
                    braces = braces.saturating_sub(1);
                    mask[*cursor] = byte;
                    *cursor += 1;
                }
                _ => {
                    mask[*cursor] = byte;
                    *cursor += 1;
                }
            }
        }
    }

    let bytes = source.as_bytes();
    let mut mask = vec![b' '; bytes.len()];
    let mut cursor = 0;
    scan_code(bytes, &mut mask, &mut cursor, false);
    mask
}

fn ascii_identifier(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'$')
}

fn skip_ascii_space(bytes: &[u8], mut cursor: usize) -> usize {
    while bytes
        .get(cursor)
        .is_some_and(|byte| byte.is_ascii_whitespace())
    {
        cursor += 1;
    }
    cursor
}

fn state_call_arity(mask: &[u8], open: usize) -> Option<usize> {
    let mut round = 0usize;
    let mut square = 0usize;
    let mut curly = 0usize;
    let mut commas = 0usize;
    let mut has_argument = false;
    let mut cursor = open + 1;
    while cursor < mask.len() {
        match mask[cursor] {
            b'(' => round += 1,
            b')' if round == 0 && square == 0 && curly == 0 => {
                return Some(if has_argument { commas + 1 } else { 0 });
            }
            b')' => round = round.saturating_sub(1),
            b'[' => square += 1,
            b']' => square = square.saturating_sub(1),
            b'{' => curly += 1,
            b'}' => curly = curly.saturating_sub(1),
            b',' if round == 0 && square == 0 && curly == 0 => commas += 1,
            byte if !byte.is_ascii_whitespace() => has_argument = true,
            _ => {}
        }
        cursor += 1;
    }
    None
}

fn contains_exact_state_marker(source: &str) -> bool {
    fn attribute_name_byte(byte: u8) -> bool {
        ascii_identifier(byte) || matches!(byte, b'-' | b':' | b'.')
    }

    let source = source.to_ascii_lowercase();
    let bytes = source.as_bytes();
    let marker = STATE_ATTR.as_bytes();
    bytes
        .windows(marker.len())
        .enumerate()
        .any(|(start, value)| {
            value == marker
                && start
                    .checked_sub(1)
                    .and_then(|before| bytes.get(before))
                    .is_none_or(|byte| !attribute_name_byte(*byte))
                && bytes
                    .get(start + marker.len())
                    .is_none_or(|byte| !attribute_name_byte(*byte))
        })
}

/// REQ-PAP-406 / DET-PAP-409: after `papyrus.chat`, require `.send(` with
/// exactly one argument. `after` is the mask index just past `chat`.
fn chat_call_violation(mask: &[u8], after: usize, ordinal: usize) -> Option<String> {
    const FORM: &str = "use the direct call papyrus.chat.send(text)";
    let mut at = skip_ascii_space(mask, after);
    if mask.get(at).copied() != Some(b'.') {
        return Some(format!(
            "script {ordinal} references papyrus.chat indirectly; {FORM} instead of aliases, wrappers, or computed access"
        ));
    }
    at = skip_ascii_space(mask, at + 1);
    let method_start = at;
    while mask.get(at).is_some_and(|byte| ascii_identifier(*byte)) {
        at += 1;
    }
    let method = std::str::from_utf8(&mask[method_start..at]).unwrap_or_default();
    if method != "send" {
        return Some(format!(
            "script {ordinal} uses papyrus.chat.{method}; the only conversation call is papyrus.chat.send(text)"
        ));
    }
    at = skip_ascii_space(mask, at);
    if mask.get(at).copied() != Some(b'(') {
        return Some(format!(
            "script {ordinal} references papyrus.chat.send without a direct call; {FORM}"
        ));
    }
    match state_call_arity(mask, at) {
        None => Some(format!(
            "script {ordinal} has an unterminated papyrus.chat.send call"
        )),
        Some(1) => None,
        Some(arity) => Some(format!(
            "script {ordinal} calls papyrus.chat.send with {arity} argument(s); {FORM}"
        )),
    }
}

fn script_state_violation(source: &str, ordinal: usize) -> Option<String> {
    if contains_exact_state_marker(source) {
        return Some(format!(
            "script {ordinal} mentions the document state element; never read or rewrite that element from JavaScript — use only direct papyrus.state.get(), papyrus.state.set(path, value), and papyrus.state.delete(path) calls"
        ));
    }
    let mask = javascript_code_mask(source);
    let needle = b"papyrus";
    let mut cursor = 0usize;
    while cursor + needle.len() <= mask.len() {
        if &mask[cursor..cursor + needle.len()] != needle
            || cursor
                .checked_sub(1)
                .and_then(|before| mask.get(before))
                .is_some_and(|byte| ascii_identifier(*byte))
            || mask
                .get(cursor + needle.len())
                .is_some_and(|byte| ascii_identifier(*byte))
        {
            cursor += 1;
            continue;
        }
        let mut at = skip_ascii_space(&mask, cursor + needle.len());
        if mask.get(at).copied() == Some(b'[') {
            return Some(format!(
                "script {ordinal} uses computed access from papyrus; use a direct call to papyrus.state.get(), papyrus.state.set(path, value), papyrus.state.delete(path), or papyrus.chat.send(text) instead"
            ));
        }
        if mask.get(at).copied() != Some(b'.') {
            cursor += needle.len();
            continue;
        }
        at = skip_ascii_space(&mask, at + 1);
        // REQ-PAP-406 / DET-PAP-409 (issue #1533): papyrus.chat has exactly
        // one form, the direct call papyrus.chat.send(text).
        if mask.get(at..).is_some_and(|tail| tail.starts_with(b"chat"))
            && !mask.get(at + 4).is_some_and(|byte| ascii_identifier(*byte))
        {
            if let Some(finding) = chat_call_violation(&mask, at + 4, ordinal) {
                return Some(finding);
            }
            cursor = at + 4;
            continue;
        }
        if !mask
            .get(at..)
            .is_some_and(|tail| tail.starts_with(b"state"))
            || mask.get(at + 5).is_some_and(|byte| ascii_identifier(*byte))
        {
            cursor += needle.len();
            continue;
        }
        at = skip_ascii_space(&mask, at + 5);
        if mask.get(at).copied() != Some(b'.') {
            return Some(format!(
                "script {ordinal} references papyrus.state indirectly; use a direct call to papyrus.state.get(), papyrus.state.set(path, value), or papyrus.state.delete(path) instead of aliases, wrappers, or computed access"
            ));
        }
        at = skip_ascii_space(&mask, at + 1);
        let method_start = at;
        while mask.get(at).is_some_and(|byte| ascii_identifier(*byte)) {
            at += 1;
        }
        let method = std::str::from_utf8(&mask[method_start..at]).unwrap_or_default();
        if !matches!(method, "get" | "set" | "delete") {
            return Some(format!(
                "script {ordinal} uses papyrus.state.{method}; the only state calls are papyrus.state.get(), papyrus.state.set(path, value), or papyrus.state.delete(path)"
            ));
        }
        at = skip_ascii_space(&mask, at);
        if mask.get(at).copied() != Some(b'(') {
            return Some(format!(
                "script {ordinal} references papyrus.state.{method} without a direct call; call papyrus.state.get(), papyrus.state.set(path, value), or papyrus.state.delete(path) directly"
            ));
        }
        let Some(arity) = state_call_arity(&mask, at) else {
            return Some(format!(
                "script {ordinal} has an unterminated papyrus.state.{method} call"
            ));
        };
        let expected = match method {
            "get" => 0,
            "set" => 2,
            _ => 1,
        };
        if arity != expected {
            let syntax = match method {
                "get" => "papyrus.state.get()",
                "set" => "papyrus.state.set(path, value)",
                _ => "papyrus.state.delete(path)",
            };
            return Some(format!(
                "script {ordinal} calls papyrus.state.{method} with {arity} argument(s); use {syntax}"
            ));
        }
        cursor = at + 1;
    }
    None
}

fn extract_executable_scripts(body: &str) -> Result<Vec<String>, ()> {
    let scripts = Rc::new(RefCell::new(Vec::<String>::new()));
    let active = Rc::new(RefCell::new(None::<usize>));
    let element_scripts = scripts.clone();
    let element_active = active.clone();
    let text_scripts = scripts.clone();
    let text_active = active.clone();
    rewrite_str(
        body,
        RewriteStrSettings::new()
            .append_element_content_handler(element!("script", move |el: &mut Element| {
                let index = if is_executable_script_element(el) {
                    let mut scripts = element_scripts.borrow_mut();
                    scripts.push(String::new());
                    Some(scripts.len() - 1)
                } else {
                    None
                };
                *element_active.borrow_mut() = index;
                let end_active = element_active.clone();
                let _ = el.on_end_tag(Box::new(move |_| {
                    *end_active.borrow_mut() = None;
                    Ok(())
                }));
                Ok(())
            }))
            .append_element_content_handler(text!("script", move |chunk| {
                if let Some(index) = *text_active.borrow() {
                    text_scripts.borrow_mut()[index].push_str(chunk.as_str());
                }
                Ok(())
            })),
    )
    .map_err(|_| ())?;
    let out = scripts.borrow().clone();
    Ok(out)
}

/// DET-PAP-478: extract every executable inline `<script>` body in document
/// order, excluding `data-papyrus-state`, external `src`, and non-JS `type`.
pub fn executable_scripts(body: &str) -> Vec<String> {
    extract_executable_scripts(body).unwrap_or_default()
}

/// Return the first deterministic document-state JavaScript policy finding.
/// Non-executable data scripts, including the state element itself, are not
/// authored behavior and are intentionally excluded.
pub fn violation(body: &str) -> Option<String> {
    let Ok(scripts) = extract_executable_scripts(body) else {
        return Some(
            "the edited document could not be inspected for JavaScript state compliance".into(),
        );
    };
    for (index, source) in scripts.iter().enumerate() {
        let ordinal = index + 1;
        if let Some(finding) = script_state_violation(source, ordinal) {
            return Some(finding);
        }
    }
    None
}

#[cfg(test)]
mod chat_tests {
    use super::violation;

    /// UT-PAP-989 (DET-PAP-409, issue #1533): only direct
    /// `papyrus.chat.send(text)` calls pass the check.
    #[test]
    fn ut_pap_989_only_direct_chat_send_calls_pass() {
        // CONFORMANCE: REQ-PAP-406 / UT-PAP-989
        // COUNTEREXAMPLE: An aliased or computed chat call passes the check,
        // or a direct call is reported.
        for compliant in [
            r#"<script>
              var saved = papyrus.state.get();
              document.getElementById('submit').addEventListener('click', function () {
                papyrus.chat.send('Report ' + saved.score).then(function () {}, function (error) {});
                papyrus.state.set('requested', true);
              });
            </script>"#,
            r#"<script>button.onclick = () => window.papyrus.chat.send("x");</script>"#,
            r#"<script>// papyrus.chat is described here
              var note = "papyrus.chat.post(1)";</script>"#,
        ] {
            assert_eq!(
                violation(compliant),
                None,
                "a direct call was refused: {compliant}"
            );
        }
        for noncompliant in [
            "<script>const c = papyrus.chat; c.send('x')</script>",
            "<script>papyrus[\"chat\"].send(x)</script>",
            "<script>papyrus.chat[\"send\"](x)</script>",
            "<script>papyrus.chat.post(x)</script>",
            "<script>papyrus.chat.send()</script>",
            "<script>papyrus.chat.send(a, b)</script>",
            "<script>var send = papyrus.chat.send; send('x')</script>",
        ] {
            let finding = violation(noncompliant)
                .unwrap_or_else(|| panic!("violation passed: {noncompliant}"));
            assert!(finding.contains("script 1"), "located: {finding}");
            assert!(
                finding.contains("papyrus.chat.send(text)"),
                "actionable: {finding}"
            );
        }
    }

    #[test]
    fn ut_pap_1188_executable_scripts_excludes_state_data_and_external_scripts() {
        // CONFORMANCE: REQ-PAP-454 / UT-PAP-1188
        // COUNTEREXAMPLE: JSON state or data <script> blocks trigger live-canvas script verification.
        let html = r#"
            <script type="application/json" data-papyrus-state>{"a":1}</script>
            <script type="application/json">{"b":2}</script>
            <script src="/external.js"></script>
            <script>const x = 1;</script>
            <script type="module">export const y = 2;</script>
        "#;
        let scripts = super::executable_scripts(html);
        assert_eq!(
            scripts,
            vec![
                "const x = 1;".to_string(),
                "export const y = 2;".to_string()
            ]
        );
    }
}
