//! Pure state machine, validation, and step planning for Backup Restore & Instance Migration
//! (`ImportBackupFlow.swift`).

/// UI phase for the backup import sheet.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum ShImportPhase {
    Inspecting,
    Password,
    Review,
    Working { message: String },
    Failed { message: String },
    Done,
}

/// User's choice when the backup's secrets are sealed with another Mac's key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum ShImportSecretsChoice {
    UseKey,
    Drop,
}

/// Minimal inspection summary needed by the import FSM.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct ShImportInspectionSummary {
    pub needs_password: bool,
    pub has_encrypted_secrets: bool,
    pub matches_current_key: bool,
}

/// Events driving the backup import state machine.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum ShImportEvent {
    InspectSucceeded { summary: ShImportInspectionSummary },
    InspectFailed { error: String },
    UnlockRequested { password: String },
    UnlockSucceeded { summary: ShImportInspectionSummary },
    UnlockFailed { error: String },
    KeyValidationFailed,
    KeyCheckStarted,
    KeyMismatch,
    StepStopping,
    StepImporting,
    StepRestarting,
    StepStarting,
    ImportFailed { error: String },
    KeychainSaveFailed { error: String },
    ImportCompleted,
}

/// Next state emitted by `sh_import_transition`.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShImportTransition {
    pub phase: ShImportPhase,
    pub password_error: Option<String>,
    pub key_error: Option<String>,
    pub should_run_unlock: bool,
}

/// Pure execution plan for `runImport()` based on inspection metadata and user input.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct ShImportPlan {
    pub needs_key_choice: bool,
    pub drop_secrets: bool,
    pub use_current_key: bool,
    pub needs_key_validation: bool,
    pub save_key_to_keychain: bool,
    pub can_start_import: bool,
}

/// Whether the user must choose how to handle the archive's encrypted secrets.
#[uniffi::export]
pub fn sh_import_needs_key_choice(has_encrypted_secrets: bool, matches_current_key: bool) -> bool {
    has_encrypted_secrets && !matches_current_key
}

/// Computes the pure import execution plan and button enablement for the review step.
#[uniffi::export]
pub fn sh_import_plan(
    has_encrypted_secrets: bool,
    matches_current_key: bool,
    choice: ShImportSecretsChoice,
    key_text: String,
    is_scratch: bool,
) -> ShImportPlan {
    let needs_key_choice = sh_import_needs_key_choice(has_encrypted_secrets, matches_current_key);
    let drop_secrets = needs_key_choice && choice == ShImportSecretsChoice::Drop;
    let needs_key_validation = needs_key_choice && choice == ShImportSecretsChoice::UseKey;
    let use_current_key = !needs_key_choice && has_encrypted_secrets;
    let save_key_to_keychain = needs_key_validation && !is_scratch;
    let can_start_import = !(needs_key_validation && key_text.trim().is_empty());

    ShImportPlan {
        needs_key_choice,
        drop_secrets,
        use_current_key,
        needs_key_validation,
        save_key_to_keychain,
        can_start_import,
    }
}

/// Pure state transition function for `ImportModel`.
#[uniffi::export]
pub fn sh_import_transition(event: ShImportEvent) -> ShImportTransition {
    match event {
        ShImportEvent::InspectSucceeded { summary } => {
            if summary.needs_password {
                ShImportTransition {
                    phase: ShImportPhase::Password,
                    password_error: None,
                    key_error: None,
                    should_run_unlock: false,
                }
            } else {
                ShImportTransition {
                    phase: ShImportPhase::Review,
                    password_error: None,
                    key_error: None,
                    should_run_unlock: false,
                }
            }
        }
        ShImportEvent::InspectFailed { error } => ShImportTransition {
            phase: ShImportPhase::Failed { message: error },
            password_error: None,
            key_error: None,
            should_run_unlock: false,
        },
        ShImportEvent::UnlockRequested { password } => {
            if password.is_empty() {
                ShImportTransition {
                    phase: ShImportPhase::Password,
                    password_error: Some("Enter the backup password.".to_string()),
                    key_error: None,
                    should_run_unlock: false,
                }
            } else {
                ShImportTransition {
                    phase: ShImportPhase::Working {
                        message: "Unlocking the backup…".to_string(),
                    },
                    password_error: None,
                    key_error: None,
                    should_run_unlock: true,
                }
            }
        }
        ShImportEvent::UnlockSucceeded { summary } => {
            if summary.needs_password {
                ShImportTransition {
                    phase: ShImportPhase::Password,
                    password_error: Some("Enter the backup password.".to_string()),
                    key_error: None,
                    should_run_unlock: false,
                }
            } else {
                ShImportTransition {
                    phase: ShImportPhase::Review,
                    password_error: None,
                    key_error: None,
                    should_run_unlock: false,
                }
            }
        }
        ShImportEvent::UnlockFailed { error } => ShImportTransition {
            phase: ShImportPhase::Password,
            password_error: Some(error),
            key_error: None,
            should_run_unlock: false,
        },
        ShImportEvent::KeyValidationFailed => ShImportTransition {
            phase: ShImportPhase::Review,
            password_error: None,
            key_error: Some("That isn't a secrets key. It's 32 bytes, base64 encoded.".to_string()),
            should_run_unlock: false,
        },
        ShImportEvent::KeyCheckStarted => ShImportTransition {
            phase: ShImportPhase::Working {
                message: "Checking the key…".to_string(),
            },
            password_error: None,
            key_error: None,
            should_run_unlock: false,
        },
        ShImportEvent::KeyMismatch => ShImportTransition {
            phase: ShImportPhase::Review,
            password_error: None,
            key_error: Some("That key doesn't match this backup.".to_string()),
            should_run_unlock: false,
        },
        ShImportEvent::StepStopping => ShImportTransition {
            phase: ShImportPhase::Working {
                message: "Stopping Vesper…".to_string(),
            },
            password_error: None,
            key_error: None,
            should_run_unlock: false,
        },
        ShImportEvent::StepImporting => ShImportTransition {
            phase: ShImportPhase::Working {
                message: "Importing the backup… this can take a few minutes.".to_string(),
            },
            password_error: None,
            key_error: None,
            should_run_unlock: false,
        },
        ShImportEvent::StepRestarting => ShImportTransition {
            phase: ShImportPhase::Working {
                message: "Restarting Vesper…".to_string(),
            },
            password_error: None,
            key_error: None,
            should_run_unlock: false,
        },
        ShImportEvent::StepStarting => ShImportTransition {
            phase: ShImportPhase::Working {
                message: "Starting Vesper…".to_string(),
            },
            password_error: None,
            key_error: None,
            should_run_unlock: false,
        },
        ShImportEvent::ImportFailed { error } => ShImportTransition {
            phase: ShImportPhase::Failed { message: error },
            password_error: None,
            key_error: None,
            should_run_unlock: false,
        },
        ShImportEvent::KeychainSaveFailed { error } => ShImportTransition {
            phase: ShImportPhase::Failed {
                message: format!(
                    "The backup was imported, but its secrets key couldn't be saved to the Keychain: {error}"
                ),
            },
            password_error: None,
            key_error: None,
            should_run_unlock: false,
        },
        ShImportEvent::ImportCompleted => ShImportTransition {
            phase: ShImportPhase::Done,
            password_error: None,
            key_error: None,
            should_run_unlock: false,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plan_handles_key_choice_and_scratch_mode() {
        let use_key_empty = sh_import_plan(
            true,
            false,
            ShImportSecretsChoice::UseKey,
            "   ".into(),
            false,
        );
        assert!(use_key_empty.needs_key_choice);
        assert!(use_key_empty.needs_key_validation);
        assert!(use_key_empty.save_key_to_keychain);
        assert!(!use_key_empty.can_start_import);

        let drop = sh_import_plan(true, false, ShImportSecretsChoice::Drop, "".into(), false);
        assert!(drop.drop_secrets);
        assert!(!drop.save_key_to_keychain);
        assert!(drop.can_start_import);

        let matching = sh_import_plan(true, true, ShImportSecretsChoice::UseKey, "".into(), false);
        assert!(!matching.needs_key_choice);
        assert!(matching.use_current_key);
        assert!(matching.can_start_import);

        let scratch = sh_import_plan(
            true,
            false,
            ShImportSecretsChoice::UseKey,
            "abc".into(),
            true,
        );
        assert!(!scratch.save_key_to_keychain);
        assert!(scratch.can_start_import);
    }

    #[test]
    fn transitions_cover_unlock_validation_and_completion() {
        let empty_pw = sh_import_transition(ShImportEvent::UnlockRequested {
            password: "".into(),
        });
        assert!(!empty_pw.should_run_unlock);
        assert_eq!(empty_pw.phase, ShImportPhase::Password);
        assert!(empty_pw.password_error.is_some());

        let valid_pw = sh_import_transition(ShImportEvent::UnlockRequested {
            password: "secret".into(),
        });
        assert!(valid_pw.should_run_unlock);
        assert_eq!(
            valid_pw.phase,
            ShImportPhase::Working {
                message: "Unlocking the backup…".into()
            }
        );

        let mismatch = sh_import_transition(ShImportEvent::KeyMismatch);
        assert_eq!(mismatch.phase, ShImportPhase::Review);
        assert_eq!(
            mismatch.key_error.as_deref(),
            Some("That key doesn't match this backup.")
        );

        let done = sh_import_transition(ShImportEvent::ImportCompleted);
        assert_eq!(done.phase, ShImportPhase::Done);
    }
}
