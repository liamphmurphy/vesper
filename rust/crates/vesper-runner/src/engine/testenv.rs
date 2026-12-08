//! A repository's test environment as setup reports it. Partial port of
//! `server/internal/runner/testenv.go`: only the setup-output parsing.
//! Left out until `server/internal/testenv` (recipes, inference, Nix
//! manifests) is ported: `testFilesScript`, `testEnvRepo`, `loadTestEnv`,
//! `testEnvServices`, `inferTestEnv` and `learnTestEnv`.

use std::collections::HashMap;

/// Starts the setup line that carries the files a first recipe is inferred
/// from.
pub const TEST_FILES_PREFIX: &str = "VESPER_TEST_FILES=";

/// Removes the test files line from setup output, returning the log and the
/// files it named (`None` when there was no valid line).
pub fn take_test_files(output: &str) -> (String, Option<HashMap<String, Vec<u8>>>) {
    let mut files = None;
    let mut log = Vec::new();
    for line in output.split('\n') {
        let Some(raw) = line.strip_prefix(TEST_FILES_PREFIX) else {
            log.push(line);
            continue;
        };
        if let Ok(text) = serde_json::from_str::<HashMap<String, String>>(raw) {
            files = Some(text.into_iter().map(|(k, v)| (k, v.into_bytes())).collect());
        }
    }
    (log.join("\n"), files)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn take_test_files_strips_the_line() {
        let (log, files) = take_test_files("a\nVESPER_TEST_FILES={\"go.mod\":\"module x\"}\nb");
        assert_eq!(log, "a\nb");
        assert_eq!(files.unwrap()["go.mod"], b"module x");
        let (log, files) = take_test_files("VESPER_TEST_FILES=not json\nc");
        assert_eq!(log, "c");
        assert!(files.is_none());
    }
}
