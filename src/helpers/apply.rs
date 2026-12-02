//! Leftover helper-apply error types. `apply_finished` is retired (DET-PAP-226).

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApplyError {
    UnknownTarget(String),
    Tool(String),
}
