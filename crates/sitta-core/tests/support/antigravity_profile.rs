#![allow(
    clippy::unwrap_used,
    reason = "Test fixtures fail immediately when setup fails."
)]

//! Helpers for tests that inspect Sitta-owned durable profile boundaries.
use crate::support::Project;
use std::path::PathBuf;

impl Project {
    pub fn antigravity_profile(
        &self,
        state: &sitta_core::antigravity::AntigravityState,
    ) -> PathBuf {
        use sha2::{Digest, Sha256};
        self.db
            .with_file_name("tasks.sqlite.gemini")
            .join(format!("{:x}", Sha256::digest(state.account.as_bytes())))
            .join(self.task.id.to_string())
            .join(state.profile_id.unwrap().to_string())
    }
}
