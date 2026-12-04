//! REQ-PAP-276..279 / DET-PAP-272: transport identities are not document keys.
pub mod ffi;
pub mod protocol;
pub mod registry;
pub mod transport;
pub mod vault_pairing;

pub use protocol::*;
pub use registry::{Device, Registry};
pub use transport::{ByteSink, Client, Library, Progress, Received, Server, STREAM_STALL};

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error(pub &'static str);
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}
impl std::error::Error for Error {}
