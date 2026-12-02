//! DET-PAP-439 (issue #1756): the `papyrus-script` helper. It runs one
//! model-written Python script in Monty and talks to the Papyrus server only
//! over its standard input and output (DET-PAP-438). It links nothing of the
//! Papyrus library, so it holds none of Papyrus's state or access.
//!
//! Its engine is tested in the library, which compiles the same source and
//! has the types those tests assert (issue #1816). `test = false` in
//! `Cargo.toml` does not stop `--all-targets` from building this binary in
//! test mode, so as a test it is empty.
#![cfg(not(test))]

#[path = "../script_tool/engine.rs"]
mod engine;
#[path = "../script_tool/protocol.rs"]
mod protocol;

use std::io::{self, BufReader, Write};

/// Monty's memory limit needs its allocator to count every byte (DD-203).
#[global_allocator]
static ALLOCATOR: monty_alloc::LimitedAllocator = monty_alloc::LimitedAllocator;

/// Room above the interpreter's own limit before the allocator ends the
/// process: the soft limit raises `MemoryError` in the script first.
const HARD_LIMIT_HEADROOM: u64 = 64 << 20;

/// DET-PAP-439 (issue #1855): enter a strict macOS Seatbelt profile before
/// reading untrusted script input. Network, process creation, file writes, and
/// user/temp/var file reads are denied by the kernel.
#[cfg(target_os = "macos")]
fn enter_macos_sandbox() -> Result<(), String> {
    use std::ffi::{c_char, CStr, CString};
    extern "C" {
        fn sandbox_init(profile: *const c_char, flags: u64, error: *mut *mut c_char) -> i32;
        fn sandbox_free_error(error: *mut c_char);
    }
    const PROFILE: &str = concat!(
        "(version 1)(allow default)",
        "(deny network*)",
        "(deny process-fork)",
        "(deny process-exec*)",
        "(deny file-write*)",
        "(deny file-read*",
        " (subpath \"/Users\")",
        " (subpath \"/System/Volumes/Data/Users\")",
        " (subpath \"/Volumes\")",
        " (subpath \"/private/var\")",
        " (subpath \"/System/Volumes/Data/private/var\")",
        " (subpath \"/private/tmp\")",
        " (subpath \"/System/Volumes/Data/private/tmp\")",
        " (subpath \"/tmp\"))",
    );
    let profile = CString::new(PROFILE).map_err(|error| error.to_string())?;
    unsafe {
        let mut error_ptr: *mut c_char = std::ptr::null_mut();
        let rc = sandbox_init(profile.as_ptr(), 0, &mut error_ptr);
        if rc == 0 {
            if !error_ptr.is_null() {
                sandbox_free_error(error_ptr);
            }
            Ok(())
        } else {
            let detail = if error_ptr.is_null() {
                "sandbox_init failed".to_string()
            } else {
                let text = CStr::from_ptr(error_ptr).to_string_lossy().into_owned();
                sandbox_free_error(error_ptr);
                text
            };
            Err(format!("papyrus-script sandbox failed: {detail}"))
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn enter_macos_sandbox() -> Result<(), String> {
    Ok(())
}

fn main() {
    let stdin = io::stdin();
    let mut input = BufReader::new(stdin.lock());
    let stdout = io::stdout();
    let mut output = stdout.lock();
    if let Err(message) = enter_macos_sandbox() {
        let failed = protocol::FromHelper::Failed {
            kind: protocol::FailureKind::Protocol,
            message,
            output: String::new(),
        };
        let _ = output.write_all(protocol::encode(&failed).as_bytes());
        let _ = output.flush();
        return;
    }
    let outcome = match engine::read_start(&mut input) {
        Ok(None) => return,
        Ok(Some(Err(message))) => Err(message),
        Ok(Some(Ok(start))) => {
            let budget = start
                .limits
                .memory_bytes
                .saturating_add(HARD_LIMIT_HEADROOM);
            if let Err(error) = monty_alloc::set_hard_limit(Some(budget as usize)) {
                eprintln!("papyrus-script: {error}");
            }
            engine::run(start, &mut input, &mut output).map_err(|error| error.to_string())
        }
        Err(error) => Err(error.to_string()),
    };
    let message = match outcome {
        Ok(message) => message,
        Err(message) => protocol::FromHelper::Failed {
            kind: protocol::FailureKind::Protocol,
            message,
            output: String::new(),
        },
    };
    let _ = output.write_all(protocol::encode(&message).as_bytes());
    let _ = output.flush();
}
