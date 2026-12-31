//! Logic proved correct with Verus. Run `scripts/verify.sh` to check the proofs.
//!
//! This crate holds plain integer logic only, so nothing outside the proofs leaks in. Public
//! functions called from unverified crates should be total: return `Option` instead of
//! `requires`, because nothing checks a `requires` clause in an ordinary cargo build.

pub mod coords;
pub mod islands;
pub mod layout;
pub mod morton;
