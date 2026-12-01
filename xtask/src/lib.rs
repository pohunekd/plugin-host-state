//! Library surface of the repository build tooling, so the commands and their
//! helpers can be tested without spawning a binary.

pub mod build;
pub mod contract_check;
pub mod digest;
pub mod package_check;
pub mod package_config;

/// A command failure: the message goes to stderr and the process exits with
/// `code`, mirroring the exit codes of the former bun scripts.
pub struct Failure {
    pub message: String,
    pub code: u8,
}

impl std::fmt::Debug for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Failure({}, {})", self.code, self.message)
    }
}

impl Failure {
    pub fn new(message: impl Into<String>, code: u8) -> Self {
        Self {
            message: message.into(),
            code,
        }
    }
}
