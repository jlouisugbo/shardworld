//! Weather noise field and lattice cache (P11-T1).

mod config;
mod field;
mod lattice;
#[allow(
    dead_code,
    non_snake_case,
    clippy::unreadable_literal,
    clippy::fn_to_numeric_cast,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss,
    clippy::similar_names,
    clippy::many_single_char_names,
    clippy::approx_constant,
    clippy::excessive_precision,
    clippy::identity_op,
    clippy::into_iter_on_ref
)]
mod noise;

#[cfg(test)]
mod tests;

pub use config::WeatherConfig;
pub use field::{WeatherKind, WeatherModel, WeatherSample};
pub use lattice::WeatherLattice;
pub use noise::{OpenSimplex2, fbm2, fbm3};
