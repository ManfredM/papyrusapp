//! Unified model selection across Papyrus (issues #1787, #1866).
//!
//! - `reference`: stable `provider/model`, `provider/auto`, `provider/catalogue` references (`DET-PAP-433`)
//! - `choice`: single `{ model, route?, thinking? }` record (`DET-PAP-434`)
//! - `providers`: canonical provider display-name and locality table (`DET-PAP-435`)
//! - `functions`: function table and function-aware `/api/models` listing (`DET-PAP-435`)
//! - `resolve`: single resolver for writing, helpers, preparation, and ambient (`DET-PAP-436`)
//! - `migrate`: one-time atomic upgrade from positional ids and global ambient models (`DET-PAP-433`, `DET-PAP-434`)

pub mod choice;
pub mod functions;
pub mod migrate;
pub mod providers;
pub mod reference;
pub mod resolve;

#[cfg(test)]
mod tests;

pub use choice::ModelChoice;
pub(crate) use functions::{hidden_providers, listing};
pub use functions::{Function, ModelListing, ProviderGroup, RowStatus};
pub use providers::{display_name, provider_group, ProviderGroupInfo};
pub use reference::{
    disambiguate, reference_for, reference_for_row, references_for, references_for_rows, ModelRef,
    Target,
};
pub use resolve::{resolve, Refusal, Resolved};
