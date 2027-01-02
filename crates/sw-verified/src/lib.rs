//! Logic proved correct with Verus. Run `scripts/verify.sh` to check the proofs.
//!
//! This crate holds integer logic and collections of opaque payloads only, so nothing outside the
//! proofs leaks in. Public functions called from unverified crates should be total: return `Option`
//! or a typed error instead of `requires`, because nothing checks a `requires` clause in an
//! ordinary cargo build.

pub mod coords;
pub mod handoff;
pub mod islands;
pub mod layout;
pub mod morton;
pub mod tick;
