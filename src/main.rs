//! Server bootstrap (SYS-PAP-001, DET-PAP-001).
//!
//! Binds exclusively to 127.0.0.1 (REQ-PAP-001) — the address is a constant,
//! never configurable to another interface.

mod app;

fn main() {
    app::bootstrap::run_main();
}
