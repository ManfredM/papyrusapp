//! Default named helpers (DET-PAP-224). The conductor assigns jobs to names
//! already on the roster; it does not found a helper by inventing a name.

/// DET-PAP-224: shipped names on every new document.
pub const DEFAULT_HELPERS: [&str; 3] = ["Writer", "Tables", "Pictures"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelperRoster {
    names: Vec<String>,
}

impl Default for HelperRoster {
    fn default() -> Self {
        Self {
            names: DEFAULT_HELPERS.iter().map(|n| (*n).to_string()).collect(),
        }
    }
}

impl HelperRoster {
    pub fn names(&self) -> &[String] {
        &self.names
    }

    pub fn contains(&self, name: &str) -> bool {
        self.names.iter().any(|n| n == name)
    }

    /// Author-added names append. Unique, trimmed, 1..=40 characters.
    pub fn add(&mut self, name: &str) -> Result<(), RosterError> {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > 40 {
            return Err(RosterError::InvalidName);
        }
        if self.contains(name) {
            return Err(RosterError::DuplicateName);
        }
        self.names.push(name.to_string());
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RosterError {
    InvalidName,
    DuplicateName,
}
