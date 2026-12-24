//! The desktop app of Oriel: its windows and views. Everything else is in `oriel-services`.

mod app;
mod copying;
pub mod shell;
pub mod texts;
mod views;

pub use app::App;

/// What the views talk to.
pub type Services =
    oriel_services::bridge::ServiceHandle<oriel_services::Service, oriel_services::Event>;
