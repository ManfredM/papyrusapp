//! The one place Papyrus creates an HTTP client (REQ-PAP-080 / DET-PAP-050, issue #1760).
//!
//! `reqwest` is shared with crates that switch on its `http2` feature, and Cargo
//! unifies features. A client built directly would therefore negotiate HTTP/2 in
//! the shipped application and HTTP/1.1 in a build without native inference.
//! Every client starts here and speaks HTTP/1.1, as before `reqwest` 0.13.
//! Certificates are verified by the operating system's verifier.

/// The builder every Papyrus HTTP client starts from: HTTP/1.1 only.
pub fn builder() -> reqwest::ClientBuilder {
    reqwest::Client::builder().http1_only()
}

/// A client with the defaults of [`builder`].
pub fn client() -> reqwest::Client {
    builder().build().expect("default HTTP client")
}
