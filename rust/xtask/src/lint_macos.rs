//! macOS/iOS Swift structural guardrails, `VesperCore` LOC ratchet, and script policy.
//!
//! Replaces the inline shell lint inside `Makefile`'s `lint-macos` target and adds:
//! - Monotonic `VesperCore` LOC ceiling (`VESPER_CORE_MAX_LOC`), ratcheted down per wave.
//! - Ban on new Node.js (`.mjs`/`.js`/`.ts`) and Python (`.py`) scripts under `scripts/` and `macos/scripts/`.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use regex::Regex;

/// Current ceiling for `macos/Sources/VesperCore/**/*.swift` total line count.
/// Baseline before Wave 1 was 66,333 LOC; after Wave 4b it was ~62,293 LOC;
/// after Wave 3 runtime slimming, Wave 4 mirror collapses, and moving domain
/// `Codable` DTOs to `domain-api-schemas.yaml` it is ~59,762 LOC; after deleting
/// pure forwarders to Rust exports and generated-conformance duplicates it is ~56,868 LOC.
pub const VESPER_CORE_MAX_LOC: usize = 56_900;

/// Files under `macos/Sources/VesperCore/` allowed to reference `URLSession`
/// (byte-transport pipe, TLS pinning, process health check, backup/update transfer).
/// This list can only shrink.
const VESPER_CORE_URLSESSION_ALLOWLIST: &[&str] = &[
    "API/APIClient.swift",
    "API/EventStream.swift",
    "Companion/CompanionConnectionManager.swift",
    "Companion/CompanionDirectClient.swift",
    "Companion/CompanionEndpointResolver.swift",
    "Companion/CompanionTLSPinning.swift",
    "Model/BackupExport.swift",
    "Model/UpdateCheck.swift",
    "Stack/StackController.swift",
];

/// Files under `macos/Sources/VesperCore/` allowed to reference `JSONEncoder`,
/// `JSONDecoder`, or `JSONSerialization` while remaining Swift DTOs migrate to Rust.
/// This list can only shrink; stale entries fail the lint so removals stay locked in.
const VESPER_CORE_JSON_CODEC_ALLOWLIST: &[&str] = &[
    "API/APIClient.swift",
    "API/KnowledgeBasesAPI.swift",
    "API/LiveUpdates.swift",
    "API/ReaderRetentionAPI.swift",
    "API/SheetsDataAPI.swift",
    "Bridge/CustomAppOSProtocol.swift",
    "Bridge/Protocol.swift",
    "Companion/CompanionConnectionManager.swift",
    "Companion/CompanionKeychain.swift",
    "Companion/CompanionLiveActivityLogic.swift",
    "Companion/CompanionModels.swift",
    "Companion/CompanionShareLogic.swift",
    "Model/BackupExport.swift",
    "Model/BackupImport.swift",
    "Model/Capture.swift",
    "Model/Drop.swift",
    "Model/InboxTray.swift",
    "Model/InspectorLogic.swift",
    "Model/Updates.swift",
    "Native/Chat/ChatCardsLogic.swift",
    "Native/Chat/ChatComposerLogic.swift",
    "Native/Chat/ChatExecutionDisplay.swift",
    "Native/Chat/ChatKeyboardAndExportLogic.swift",
    "Native/Chat/ChatScriptActivity.swift",
    "Native/Chat/ChatScriptInspectorLogic.swift",
    "Native/Chat/ChatStreamStore.swift",
    "Native/Chat/ChatTurnActivity.swift",
    "Native/Chat/RichBlocks/ChatRichBlock.swift",
    "Native/Chat/RichBlocks/ChatRichBlocksTabletop+Rules.swift",
    "Native/CommandPaletteLogic.swift",
    "Native/CompanionActivityLogic.swift",
    "Native/CompanionKnowledgeLogic.swift",
    "Native/CustomApps/CustomAppBridgeLogic.swift",
    "Native/Designs/DesignLayoutAndRouter.swift",
    "Native/Designs/DesignSchemaAndMetrics.swift",
    "Native/Knowledge/KnowledgePanelsLogic.swift",
    "Native/KnowledgeAPI.swift",
    "Native/KnowledgeShellLogic.swift",
    "Native/NodeGraph/RunGraphLogic.swift",
    "Native/NodeGraph/WorkflowsLogic.swift",
    "Native/Print/PrintDocumentBuilder.swift",
    "Native/ScheduledLogic.swift",
    "Native/SpeechFallback.swift",
    "Settings/NativeSettings.swift",
    "Settings/PaletteTokens.swift",
    "Settings/SessionStore.swift",
    "Settings/SettingsStore.swift",
];

/// Files under `macos/Sources/VesperCore/` allowed to reference `Codable`, `Decodable`,
/// or `Encodable` while remaining Swift DTOs migrate to `domain-api-schemas.yaml` / Rust.
/// This list can only shrink; stale entries fail the lint so removals stay locked in.
const VESPER_CORE_CODABLE_ALLOWLIST: &[&str] = &[
    "API/APIClient.swift",
    "API/APIModels.swift",
    "API/InboxMonitor.swift",
    "API/KnowledgeBasesAPI.swift",
    "API/MailComposeAPI.swift",
    "API/PRWorkbenchAPI.swift",
    "API/ReaderRetentionAPI.swift",
    "API/RunMonitor.swift",
    "API/SheetsDataAPI.swift",
    "API/SkillProposalsAPI.swift",
    "Bridge/CustomAppOSProtocol.swift",
    "Bridge/Protocol.swift",
    "Companion/CompanionLiveActivityLogic.swift",
    "Companion/CompanionModels.swift",
    "Model/RailLogic.swift",
    "Model/SplitPaneTree.swift",
    "Model/Thermal.swift",
    "Native/ActivitySceneModel.swift",
    "Native/Chat/ChatComposerLogic.swift",
    "Native/Chat/ChatTurnActivity.swift",
    "Native/Chat/DockChatsAPI.swift",
    "Native/Chat/RichBlocks/ChatRichBlocksTabletop+Rules.swift",
    "Native/Chat/RichBlocks/ChatRichBlocksTabletop.swift",
    "Native/CommandPaletteLogic.swift",
    "Native/CustomAppStandaloneLogic.swift",
    "Native/Designs/DesignLayoutAndRouter.swift",
    "Native/Designs/DesignSchemaAndMetrics.swift",
    "Native/HttpClientAPI.swift",
    "Native/Knowledge/KnowledgePanelsLogic.swift",
    "Native/KnowledgeAPI.swift",
    "Native/NodeGraph/ELKLayoutEngine.swift",
    "Native/NodeGraph/WorkflowsLogic.swift",
    "Native/Print/PrintDocumentBuilder.swift",
    "Native/Slides/SlideSchemaAndGeometry.swift",
    "Native/SpeechFallback.swift",
    "Settings/NativeSettings.swift",
    "Settings/PaletteTokens.swift",
    "Settings/SessionStore.swift",
    "Stack/StackController.swift",
    "Stack/StackHealthLogic.swift",
];

pub fn run(repo_root: &Path) -> Result<bool> {
    let mut errors: Vec<String> = Vec::new();

    check_no_at_main_in_main_swift(repo_root, &mut errors)?;
    check_logic_files_import_vesper_client(repo_root, &mut errors)?;
    check_retired_files(repo_root, &mut errors);
    check_vesper_core_loc_ratchet(repo_root, VESPER_CORE_MAX_LOC, &mut errors)?;
    check_vesper_core_token_allowlist(
        repo_root,
        r"\bURLSession\b",
        "URLSession",
        VESPER_CORE_URLSESSION_ALLOWLIST,
        &mut errors,
    )?;
    check_vesper_core_token_allowlist(
        repo_root,
        r"\b(JSONEncoder|JSONDecoder|JSONSerialization)\b",
        "JSONEncoder/JSONDecoder/JSONSerialization",
        VESPER_CORE_JSON_CODEC_ALLOWLIST,
        &mut errors,
    )?;
    check_vesper_core_token_allowlist(
        repo_root,
        r"\b(Codable|Decodable|Encodable)\b",
        "Codable/Decodable/Encodable",
        VESPER_CORE_CODABLE_ALLOWLIST,
        &mut errors,
    )?;
    check_no_node_or_python_scripts(repo_root, &mut errors)?;

    if errors.is_empty() {
        Ok(true)
    } else {
        for err in &errors {
            eprintln!("Error: {err}");
        }
        Ok(false)
    }
}

fn check_no_at_main_in_main_swift(repo_root: &Path, errors: &mut Vec<String>) -> Result<()> {
    let re = Regex::new(r"^[ \t]*@main([^A-Za-z0-9_]|$)").context("compile @main regex")?;
    let mut bad = Vec::new();
    for dir in ["macos", "ios"] {
        let root = repo_root.join(dir);
        if !root.is_dir() {
            continue;
        }
        for path in walk_files(&root, &[".build"])? {
            if path.file_name().and_then(|n| n.to_str()) != Some("main.swift") {
                continue;
            }
            let content =
                fs::read_to_string(&path).with_context(|| format!("read {}", path.display()))?;
            if content.lines().any(|line| re.is_match(line)) {
                bad.push(rel_posix(repo_root, &path));
            }
        }
    }
    if !bad.is_empty() {
        errors.push(format!(
            "@main cannot live in a file named main.swift (breaks Xcode 26 / Swift 6.2 swift build). Rename to CLI.swift or App.swift: {}",
            bad.join(" ")
        ));
    }
    Ok(())
}

fn check_logic_files_import_vesper_client(
    repo_root: &Path,
    errors: &mut Vec<String>,
) -> Result<()> {
    let re =
        Regex::new(r"^[ \t]*import[ \t]+VesperClient([ \t]|$)").context("compile import regex")?;
    let vc_dir = repo_root.join("macos/Sources/VesperCore");
    if !vc_dir.is_dir() {
        return Ok(());
    }
    let mut unported = Vec::new();
    for path in walk_files(&vc_dir, &[])? {
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !name.ends_with("Logic.swift") {
            continue;
        }
        let content =
            fs::read_to_string(&path).with_context(|| format!("read {}", path.display()))?;
        if !content.lines().any(|line| re.is_match(line)) {
            unported.push(rel_posix(repo_root, &path));
        }
    }
    if !unported.is_empty() {
        errors.push(format!(
            "*Logic.swift files in macos/Sources/VesperCore must delegate portable logic to rust/vesper-client (import VesperClient): {}",
            unported.join(" ")
        ));
    }
    Ok(())
}

fn check_retired_files(repo_root: &Path, errors: &mut Vec<String>) {
    if repo_root
        .join("macos/Sources/VesperCore/API/Generated")
        .is_dir()
    {
        errors.push(
            "macos/Sources/VesperCore/API/Generated is retired; OpenAPI Swift bindings are generated by rust/vesper-client into git-ignored macos/staged/rust-ffi/API".to_string(),
        );
    }
    if repo_root
        .join("macos/Sources/VesperCore/API/RustBridge.swift")
        .is_file()
    {
        errors.push(
            "macos/Sources/VesperCore/API/RustBridge.swift is retired; export typed UniFFI records and functions from rust/vesper-client instead of JSON-over-FFI".to_string(),
        );
    }
}

fn check_vesper_core_loc_ratchet(
    repo_root: &Path,
    max_loc: usize,
    errors: &mut Vec<String>,
) -> Result<()> {
    let vc_dir = repo_root.join("macos/Sources/VesperCore");
    if !vc_dir.is_dir() {
        return Ok(());
    }
    let mut total_lines = 0usize;
    for path in walk_files(&vc_dir, &[])? {
        if path.extension().and_then(|e| e.to_str()) != Some("swift") {
            continue;
        }
        let bytes = fs::read(&path).with_context(|| format!("read {}", path.display()))?;
        total_lines += bytes.iter().filter(|&&b| b == b'\n').count();
    }
    if total_lines > max_loc {
        errors.push(format!(
            "macos/Sources/VesperCore has {total_lines} Swift LOC, exceeding the ratchet ceiling of {max_loc} LOC. Port new portable logic into rust/vesper-client instead of growing VesperCore."
        ));
    }
    Ok(())
}

fn check_vesper_core_token_allowlist(
    repo_root: &Path,
    pattern: &str,
    label: &str,
    allowlist: &[&str],
    errors: &mut Vec<String>,
) -> Result<()> {
    let vc_dir = repo_root.join("macos/Sources/VesperCore");
    if !vc_dir.is_dir() {
        return Ok(());
    }
    let re = Regex::new(pattern).with_context(|| format!("compile {label} regex"))?;
    let mut matched = std::collections::BTreeSet::new();
    for path in walk_files(&vc_dir, &[])? {
        if path.extension().and_then(|e| e.to_str()) != Some("swift") {
            continue;
        }
        let content =
            fs::read_to_string(&path).with_context(|| format!("read {}", path.display()))?;
        if re.is_match(&content) {
            matched.insert(rel_posix(&vc_dir, &path));
        }
    }
    let allowed: std::collections::BTreeSet<String> =
        allowlist.iter().map(|s| (*s).to_string()).collect();
    let unexpected: Vec<&String> = matched.difference(&allowed).collect();
    if !unexpected.is_empty() {
        errors.push(format!(
            "New {label} usage in macos/Sources/VesperCore is forbidden (port DTOs/logic to rust/vesper-client or domain-api-schemas.yaml): {}",
            unexpected
                .into_iter()
                .map(String::as_str)
                .collect::<Vec<_>>()
                .join(" ")
        ));
    }
    let stale: Vec<&String> = allowed.difference(&matched).collect();
    if !stale.is_empty() {
        errors.push(format!(
            "Stale {label} allowlist entries in rust/xtask/src/lint_macos.rs (remove them to ratchet down): {}",
            stale
                .into_iter()
                .map(String::as_str)
                .collect::<Vec<_>>()
                .join(" ")
        ));
    }
    Ok(())
}

fn check_no_node_or_python_scripts(repo_root: &Path, errors: &mut Vec<String>) -> Result<()> {
    let banned_exts = ["js", "mjs", "cjs", "ts", "py"];
    let mut offenders = Vec::new();
    for dir in ["scripts", "macos/scripts"] {
        let root = repo_root.join(dir);
        if !root.is_dir() {
            continue;
        }
        for path in walk_files(&root, &[])? {
            let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
                continue;
            };
            if !banned_exts.contains(&ext) {
                continue;
            }
            offenders.push(rel_posix(repo_root, &path));
        }
    }
    if !offenders.is_empty() {
        errors.push(format!(
            "Node.js and Python scripts under scripts/ and macos/scripts/ are retired; implement tooling in rust/xtask instead: {}",
            offenders.join(" ")
        ));
    }
    Ok(())
}

pub fn walk_files(root: &Path, skip_dirs: &[&str]) -> Result<Vec<PathBuf>> {
    let mut out = Vec::new();
    walk_recursive(root, skip_dirs, &mut out)?;
    out.sort();
    Ok(out)
}

fn walk_recursive(dir: &Path, skip_dirs: &[&str], out: &mut Vec<PathBuf>) -> Result<()> {
    for entry in fs::read_dir(dir).with_context(|| format!("read dir {}", dir.display()))? {
        let entry = entry?;
        let path = entry.path();
        let file_type = entry.file_type()?;
        if file_type.is_symlink() {
            continue;
        }
        if file_type.is_dir() {
            let name = entry.file_name();
            if let Some(s) = name.to_str()
                && skip_dirs.contains(&s)
            {
                continue;
            }
            walk_recursive(&path, skip_dirs, out)?;
        } else if file_type.is_file() {
            out.push(path);
        }
    }
    Ok(())
}

pub fn rel_posix(root: &Path, path: &Path) -> String {
    let rel = path.strip_prefix(root).unwrap_or(path);
    rel.to_string_lossy().replace('\\', "/")
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn ratchet_catches_overflow_and_banned_scripts() {
        let tmp = TempDir::new().unwrap();
        let vc = tmp.path().join("macos/Sources/VesperCore");
        fs::create_dir_all(&vc).unwrap();
        fs::write(
            vc.join("FooLogic.swift"),
            "import VesperClient\nlet x = 1\nlet y = 2\n",
        )
        .unwrap();

        let mut errs = Vec::new();
        check_vesper_core_loc_ratchet(tmp.path(), 2, &mut errs).unwrap();
        assert_eq!(errs.len(), 1);
        assert!(errs[0].contains("exceeding the ratchet ceiling"));

        let scripts = tmp.path().join("scripts");
        fs::create_dir_all(&scripts).unwrap();
        fs::write(scripts.join("bad.py"), "print(1)\n").unwrap();
        let mac_scripts = tmp.path().join("macos/scripts");
        fs::create_dir_all(&mac_scripts).unwrap();
        fs::write(mac_scripts.join("gen.mjs"), "console.log(1)\n").unwrap();
        let mut script_errs = Vec::new();
        check_no_node_or_python_scripts(tmp.path(), &mut script_errs).unwrap();
        assert_eq!(script_errs.len(), 1);
        assert!(script_errs[0].contains("scripts/bad.py"));
        assert!(script_errs[0].contains("macos/scripts/gen.mjs"));
    }

    #[test]
    fn token_allowlist_catches_new_and_stale_entries() {
        let tmp = TempDir::new().unwrap();
        let vc = tmp.path().join("macos/Sources/VesperCore");
        fs::create_dir_all(&vc).unwrap();
        fs::write(vc.join("Bad.swift"), "let enc = JSONEncoder()\n").unwrap();
        fs::write(vc.join("Clean.swift"), "let x = 1\n").unwrap();

        let mut errs = Vec::new();
        check_vesper_core_token_allowlist(
            tmp.path(),
            r"\b(JSONEncoder|JSONDecoder|JSONSerialization)\b",
            "JSONEncoder/JSONDecoder/JSONSerialization",
            &["Clean.swift"],
            &mut errs,
        )
        .unwrap();
        assert_eq!(errs.len(), 2);
        assert!(errs[0].contains("Bad.swift"));
        assert!(errs[1].contains("Clean.swift"));
    }
}
