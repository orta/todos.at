//! # attodo-sync
//!
//! The reference implementation of the attodo sync engine: merging overlays
//! (SPEC.md §5), the replica, pull and push (§8), adoption (§5.7), and the
//! views (§6).
//!
//! The crate does no I/O. Everything that talks to atproto hosts goes through
//! [`transport::Transport`]; [`sim`] implements it in memory with the
//! reference PDS's semantics, for tests and for the model checker.
//!
//! See `VERIFICATION.md` for what is proved, model-checked and tested, and for
//! the places where this implementation departs from the draft spec.

pub mod adopt;
pub mod cid;
pub mod datetime;
pub mod device;
pub mod lthash;
pub mod merge;
pub mod moves;
pub mod overlay;
pub mod own;
pub mod persist;
pub mod plan;
pub mod position;
pub mod pull;
pub mod repeat;
pub mod replica;
pub mod schema;
pub mod sim;
pub mod sync;
pub mod syntax;
pub mod tid;
pub mod todos;
pub mod transport;
pub mod value;
pub mod views;

#[cfg(kani)]
mod proofs;

/// The README's example, compiled and run as a doctest.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
