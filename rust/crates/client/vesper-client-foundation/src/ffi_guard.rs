//! Fault-isolation helpers for coarse UniFFI entry points.
//!
//! Unwinding across an `extern "C"` FFI boundary aborts the host process.
//! Wrapping coarse parsing, layout, and reducer entry points in
//! [`catch_ffi_unwind`] or [`catch_ffi_result`] turns an unexpected panic on
//! malformed input into a safe fallback value or typed error instead of
//! crashing the native desktop/mobile shell.

use std::any::Any;
use std::panic::{AssertUnwindSafe, catch_unwind};

/// Extracts a human-readable diagnostic from a caught panic payload.
pub fn panic_payload_message(payload: &(dyn Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "unexpected internal panic".to_string()
    }
}

/// Runs `f` behind [`std::panic::catch_unwind`], returning
/// `fallback(diagnostic)` if `f` panics instead of unwinding across FFI.
pub fn catch_ffi_unwind<T>(
    op: &'static str,
    f: impl FnOnce() -> T,
    fallback: impl FnOnce(String) -> T,
) -> T {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(val) => val,
        Err(payload) => {
            let detail = panic_payload_message(payload.as_ref());
            fallback(format!("{op}: {detail}"))
        }
    }
}

/// Runs fallible `f` behind [`std::panic::catch_unwind`], mapping any panic
/// into `Err(on_panic(diagnostic))`.
pub fn catch_ffi_result<T, E>(
    op: &'static str,
    f: impl FnOnce() -> Result<T, E>,
    on_panic: impl FnOnce(String) -> E,
) -> Result<T, E> {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(res) => res,
        Err(payload) => {
            let detail = panic_payload_message(payload.as_ref());
            Err(on_panic(format!("{op}: {detail}")))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catch_ffi_unwind_passes_through_ok_and_recovers_from_panics() {
        let ok = catch_ffi_unwind("test_ok", || 42, |_| 0);
        assert_eq!(ok, 42);

        let recovered_str = catch_ffi_unwind("parse_markdown", || panic!("bad slice"), |msg| msg);
        assert_eq!(recovered_str, "parse_markdown: bad slice");

        let recovered_string = catch_ffi_unwind(
            "elk_layout",
            || panic!("index {} out of bounds", 7),
            |msg| msg,
        );
        assert_eq!(recovered_string, "elk_layout: index 7 out of bounds");

        let recovered_other =
            catch_ffi_unwind("opaque", || std::panic::panic_any(123_u32), |msg| msg);
        assert_eq!(recovered_other, "opaque: unexpected internal panic");
    }

    #[test]
    fn catch_ffi_result_preserves_ok_err_and_converts_panics() {
        let ok: Result<i32, String> = catch_ffi_result("op", || Ok(7), |e| e);
        assert_eq!(ok, Ok(7));

        let err: Result<i32, String> =
            catch_ffi_result("op", || Err("domain error".to_string()), |e| e);
        assert_eq!(err, Err("domain error".to_string()));

        let panicked: Result<i32, String> =
            catch_ffi_result("em_mermaid_render", || panic!("overflow"), |e| e);
        assert_eq!(panicked, Err("em_mermaid_render: overflow".to_string()));
    }
}
