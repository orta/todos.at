//! Kani proof harnesses. Run with `cargo kani` (see VERIFICATION.md).
//!
//! Each harness proves its property for *every* input in its domain, by
//! bounded model checking of this crate's actual code: not a model of it.

mod cbor;
mod codec;
mod lthash;
mod merge;
mod syntax;
mod tid;
mod varint;
