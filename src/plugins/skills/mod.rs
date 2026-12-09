//! Installed Agent Skill discovery and progressive disclosure (DET-PAP-194).

mod catalogue;
pub(crate) mod format;
mod reader;

pub use catalogue::{SkillCatalog, SkillCatalogError, SkillLookupError};
pub use format::{
    SkillDescriptor, SkillDiagnostic, SkillResourceDescriptor, SkillResourceKind, SkillRoute,
};
pub use reader::{ActivatedSkill, SkillReadError};

#[cfg(test)]
mod tests;
