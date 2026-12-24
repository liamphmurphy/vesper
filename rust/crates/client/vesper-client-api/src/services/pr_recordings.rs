//! PR Workbench and Recordings REST API services (Wave 4b).

use serde::{Deserialize, Serialize};

fn default_none_str() -> String {
    "none".to_string()
}

// MARK: - PR Workbench DTOs

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiPrCiSummary {
    #[serde(default = "default_none_str")]
    pub state: String,
    #[serde(default)]
    pub total: i64,
    #[serde(default)]
    pub passing: i64,
    #[serde(default)]
    pub failing: i64,
    #[serde(default)]
    pub pending: i64,
    #[serde(default)]
    pub skipped: i64,
}

impl Default for ApiPrCiSummary {
    fn default() -> Self {
        Self {
            state: default_none_str(),
            total: 0,
            passing: 0,
            failing: 0,
            pending: 0,
            skipped: 0,
        }
    }
}

// MARK: - PR Workbench Request Bodies

// MARK: - PR Workbench Service Functions

// MARK: - Recordings DTOs

// MARK: - Recordings Request Bodies

// MARK: - Recordings Service Functions

#[cfg(test)]
mod tests {}
