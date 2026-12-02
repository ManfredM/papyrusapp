// REQ-PAP-096 / DET-PAP-066: pure projection shared by build.rs and its unit
// conformance test. Inputs are command stdout only after a successful Git
// invocation; invalid output degrades to the next honest source.
pub fn resolve_outputs(symbolic_ref: Option<&[u8]>, detached_commit: Option<&[u8]>) -> String {
    if let Some(branch) = symbolic_ref.and_then(valid_branch) {
        return branch.to_owned();
    }
    if let Some(commit) = detached_commit.and_then(valid_commit) {
        return format!("detached@{commit}");
    }
    "unavailable".to_owned()
}

fn line(output: &[u8]) -> Option<&str> {
    let value = std::str::from_utf8(output).ok()?;
    let value = value.trim_end_matches(['\r', '\n']);
    (!value.is_empty() && !value.chars().any(char::is_control)).then_some(value)
}

fn valid_branch(output: &[u8]) -> Option<&str> {
    line(output)
}

fn valid_commit(output: &[u8]) -> Option<&str> {
    let value = line(output)?;
    (value.len() == 12 && value.bytes().all(|byte| byte.is_ascii_hexdigit())).then_some(value)
}
