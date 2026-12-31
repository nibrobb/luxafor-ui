//! Logging macros that work whether or not the `tracing` feature is enabled.
//!
//! With `tracing` enabled these are re-exports of the `tracing` macros. Without
//! it they expand to code that is type-checked but never runs, so call sites
//! need no `#[cfg(feature = "tracing")]` guard and their arguments never trigger
//! "unused variable" warnings.
//!
//! Only `format!`-style arguments are supported, not `tracing`'s structured
//! `field = value` syntax.

// Not every macro is used in every feature combination.
#![allow(unused_imports, unused_macros)]

#[cfg(feature = "tracing")]
pub(crate) use tracing::{debug, error, info};

#[cfg(not(feature = "tracing"))]
mod noop {
    macro_rules! debug {
        ($($arg:tt)*) => {{
            if false {
                let _ = ::std::format_args!($($arg)*);
            }
        }};
    }

    macro_rules! info {
        ($($arg:tt)*) => {{
            if false {
                let _ = ::std::format_args!($($arg)*);
            }
        }};
    }

    macro_rules! error {
        ($($arg:tt)*) => {{
            if false {
                let _ = ::std::format_args!($($arg)*);
            }
        }};
    }

    pub(crate) use {debug, error, info};
}

#[cfg(not(feature = "tracing"))]
pub(crate) use noop::{debug, error, info};
