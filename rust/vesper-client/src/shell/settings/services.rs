//! macOS Automator Quick Actions ("Send to Vesper" & "Send Text to Vesper") workflow generation
//! (`Services.swift`).

use std::sync::OnceLock;

use regex::Regex;

/// Descriptor for an Automator Quick Action workflow bundle.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShSetQuickActionSpec {
    pub name: String,
    pub script: String,
    pub input_method: i64,
    pub input_type: String,
    pub send_file_types: Vec<String>,
    pub send_types: Vec<String>,
}

pub const FILES_ACTION_NAME: &str = "Send to Vesper";
pub const TEXT_ACTION_NAME: &str = "Send Text to Vesper";

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// Single-quotes a string for a POSIX shell.
#[uniffi::export]
pub fn sh_set_services_sh_quote(s: String) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// Builds the shell script for the "Send to Vesper" (files) Quick Action.
#[uniffi::export]
pub fn sh_set_services_files_script(app_path: String) -> String {
    format!("open -a {} \"$@\"\n", sh_set_services_sh_quote(app_path))
}

/// Builds the shell script for the "Send Text to Vesper" Quick Action.
#[uniffi::export]
pub fn sh_set_services_text_script(app_path: String) -> String {
    format!(
        "dir=\"$(mktemp -d -t vesper-text)\" || exit 1\n\
         f=\"$dir/Selected text.txt\"\n\
         cat > \"$f\"\n\
         [ -s \"$f\" ] || exit 0\n\
         open -a {} \"$f\"\n",
        sh_set_services_sh_quote(app_path)
    )
}

/// Returns the two Quick Action workflow specs for `app_path`.
#[uniffi::export]
pub fn sh_set_services_specs(app_path: String) -> Vec<ShSetQuickActionSpec> {
    vec![
        ShSetQuickActionSpec {
            name: FILES_ACTION_NAME.into(),
            script: sh_set_services_files_script(app_path.clone()),
            input_method: 1,
            input_type: "com.apple.Automator.fileSystemObject".into(),
            send_file_types: vec!["public.item".into()],
            send_types: vec![],
        },
        ShSetQuickActionSpec {
            name: TEXT_ACTION_NAME.into(),
            script: sh_set_services_text_script(app_path),
            input_method: 0,
            input_type: "com.apple.Automator.text".into(),
            send_file_types: vec![],
            send_types: vec!["NSStringPboardType".into(), "public.utf8-plain-text".into()],
        },
    ]
}

/// Generates `Contents/Info.plist` for an Automator Quick Action.
#[uniffi::export]
pub fn sh_set_services_info_plist(spec: ShSetQuickActionSpec) -> String {
    let array_xml = |key: &str, values: &[String]| -> String {
        if values.is_empty() {
            return String::new();
        }
        let items = values
            .iter()
            .map(|v| format!("\t\t\t\t<string>{}</string>", xml_escape(v)))
            .collect::<Vec<_>>()
            .join("\n");
        format!("\t\t\t<key>{key}</key>\n\t\t\t<array>\n{items}\n\t\t\t</array>\n")
    };
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n\
         <dict>\n\
         \t<key>NSServices</key>\n\
         \t<array>\n\
         \t\t<dict>\n\
         \t\t\t<key>NSMenuItem</key>\n\
         \t\t\t<dict>\n\
         \t\t\t\t<key>default</key>\n\
         \t\t\t\t<string>{}</string>\n\
         \t\t\t</dict>\n\
         \t\t\t<key>NSMessage</key>\n\
         \t\t\t<string>runWorkflowAsService</string>\n\
         {}{}\t\t</dict>\n\
         \t</array>\n\
         </dict>\n\
         </plist>\n",
        xml_escape(&spec.name),
        array_xml("NSSendFileTypes", &spec.send_file_types),
        array_xml("NSSendTypes", &spec.send_types),
    )
}

/// Generates `Contents/document.wflow` for an Automator Quick Action.
#[uniffi::export]
pub fn sh_set_services_document_wflow(spec: ShSetQuickActionSpec) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n\
         <dict>\n\
         \t<key>AMApplicationBuild</key>\n\
         \t<string>523</string>\n\
         \t<key>AMApplicationVersion</key>\n\
         \t<string>2.10</string>\n\
         \t<key>AMDocumentVersion</key>\n\
         \t<string>2</string>\n\
         \t<key>actions</key>\n\
         \t<array>\n\
         \t\t<dict>\n\
         \t\t\t<key>action</key>\n\
         \t\t\t<dict>\n\
         \t\t\t\t<key>AMAccepts</key>\n\
         \t\t\t\t<dict>\n\
         \t\t\t\t\t<key>Container</key>\n\
         \t\t\t\t\t<string>List</string>\n\
         \t\t\t\t\t<key>Optional</key>\n\
         \t\t\t\t\t<true/>\n\
         \t\t\t\t\t<key>Types</key>\n\
         \t\t\t\t\t<array>\n\
         \t\t\t\t\t\t<string>com.apple.cocoa.string</string>\n\
         \t\t\t\t\t</array>\n\
         \t\t\t\t</dict>\n\
         \t\t\t\t<key>AMActionVersion</key>\n\
         \t\t\t\t<string>2.0.3</string>\n\
         \t\t\t\t<key>AMApplication</key>\n\
         \t\t\t\t<array>\n\
         \t\t\t\t\t<string>Automator</string>\n\
         \t\t\t\t</array>\n\
         \t\t\t\t<key>AMParameterProperties</key>\n\
         \t\t\t\t<dict>\n\
         \t\t\t\t\t<key>COMMAND_STRING</key>\n\
         \t\t\t\t\t<dict/>\n\
         \t\t\t\t\t<key>CheckedForUserDefaultShell</key>\n\
         \t\t\t\t\t<dict/>\n\
         \t\t\t\t\t<key>inputMethod</key>\n\
         \t\t\t\t\t<dict/>\n\
         \t\t\t\t\t<key>shell</key>\n\
         \t\t\t\t\t<dict/>\n\
         \t\t\t\t\t<key>source</key>\n\
         \t\t\t\t\t<dict/>\n\
         \t\t\t\t</dict>\n\
         \t\t\t\t<key>AMProvides</key>\n\
         \t\t\t\t<dict>\n\
         \t\t\t\t\t<key>Container</key>\n\
         \t\t\t\t\t<string>List</string>\n\
         \t\t\t\t\t<key>Types</key>\n\
         \t\t\t\t\t<array>\n\
         \t\t\t\t\t\t<string>com.apple.cocoa.string</string>\n\
         \t\t\t\t\t</array>\n\
         \t\t\t\t</dict>\n\
         \t\t\t\t<key>ActionBundlePath</key>\n\
         \t\t\t\t<string>/System/Library/Automator/Run Shell Script.action</string>\n\
         \t\t\t\t<key>ActionName</key>\n\
         \t\t\t\t<string>Run Shell Script</string>\n\
         \t\t\t\t<key>ActionParameters</key>\n\
         \t\t\t\t<dict>\n\
         \t\t\t\t\t<key>COMMAND_STRING</key>\n\
         \t\t\t\t\t<string>{}</string>\n\
         \t\t\t\t\t<key>CheckedForUserDefaultShell</key>\n\
         \t\t\t\t\t<true/>\n\
         \t\t\t\t\t<key>inputMethod</key>\n\
         \t\t\t\t\t<integer>{}</integer>\n\
         \t\t\t\t\t<key>shell</key>\n\
         \t\t\t\t\t<string>/bin/zsh</string>\n\
         \t\t\t\t\t<key>source</key>\n\
         \t\t\t\t\t<string></string>\n\
         \t\t\t\t</dict>\n\
         \t\t\t\t<key>BundleIdentifier</key>\n\
         \t\t\t\t<string>com.apple.RunShellScript</string>\n\
         \t\t\t\t<key>CFBundleVersion</key>\n\
         \t\t\t\t<string>2.0.3</string>\n\
         \t\t\t\t<key>CanShowSelectedItemsWhenRun</key>\n\
         \t\t\t\t<false/>\n\
         \t\t\t\t<key>CanShowWhenRun</key>\n\
         \t\t\t\t<true/>\n\
         \t\t\t\t<key>Category</key>\n\
         \t\t\t\t<array>\n\
         \t\t\t\t\t<string>AMCategoryUtilities</string>\n\
         \t\t\t\t</array>\n\
         \t\t\t\t<key>Class Name</key>\n\
         \t\t\t\t<string>RunShellScriptAction</string>\n\
         \t\t\t\t<key>InputUUID</key>\n\
         \t\t\t\t<string>7C2E7C5A-1D3F-4C3B-9D5E-1A2B3C4D5E6F</string>\n\
         \t\t\t\t<key>Keywords</key>\n\
         \t\t\t\t<array>\n\
         \t\t\t\t\t<string>Shell</string>\n\
         \t\t\t\t\t<string>Script</string>\n\
         \t\t\t\t</array>\n\
         \t\t\t\t<key>OutputUUID</key>\n\
         \t\t\t\t<string>8D3F8D6B-2E4A-4D4C-AE6F-2B3C4D5E6F70</string>\n\
         \t\t\t\t<key>UUID</key>\n\
         \t\t\t\t<string>9E4A9E7C-3F5B-4E5D-BF70-3C4D5E6F7081</string>\n\
         \t\t\t\t<key>UnlocalizedApplications</key>\n\
         \t\t\t\t<array>\n\
         \t\t\t\t\t<string>Automator</string>\n\
         \t\t\t\t</array>\n\
         \t\t\t\t<key>arguments</key>\n\
         \t\t\t\t<dict/>\n\
         \t\t\t\t<key>isViewVisible</key>\n\
         \t\t\t\t<integer>1</integer>\n\
         \t\t\t</dict>\n\
         \t\t\t<key>isViewVisible</key>\n\
         \t\t\t<integer>1</integer>\n\
         \t\t</dict>\n\
         \t</array>\n\
         \t<key>connectors</key>\n\
         \t<dict/>\n\
         \t<key>workflowMetaData</key>\n\
         \t<dict>\n\
         \t\t<key>applicationBundleIDsByPath</key>\n\
         \t\t<dict/>\n\
         \t\t<key>applicationPaths</key>\n\
         \t\t<array/>\n\
         \t\t<key>inputTypeIdentifier</key>\n\
         \t\t<string>{}</string>\n\
         \t\t<key>outputTypeIdentifier</key>\n\
         \t\t<string>com.apple.Automator.nothing</string>\n\
         \t\t<key>presentationMode</key>\n\
         \t\t<integer>15</integer>\n\
         \t\t<key>processesInput</key>\n\
         \t\t<false/>\n\
         \t\t<key>serviceInputTypeIdentifier</key>\n\
         \t\t<string>{}</string>\n\
         \t\t<key>serviceOutputTypeIdentifier</key>\n\
         \t\t<string>com.apple.Automator.nothing</string>\n\
         \t\t<key>serviceProcessesInput</key>\n\
         \t\t<false/>\n\
         \t\t<key>systemImageName</key>\n\
         \t\t<string>NSActionTemplate</string>\n\
         \t\t<key>useAutomaticInputType</key>\n\
         \t\t<false/>\n\
         \t\t<key>workflowTypeIdentifier</key>\n\
         \t\t<string>com.apple.Automator.servicesMenu</string>\n\
         \t</dict>\n\
         </dict>\n\
         </plist>\n",
        xml_escape(&spec.script),
        spec.input_method,
        spec.input_type,
        spec.input_type,
    )
}

/// Extracts the enclosing `.app` bundle path from an executable path, or `None` if not in a bundle.
#[uniffi::export]
pub fn sh_set_services_app_bundle_path(executable_path: String) -> Option<String> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"^(.*?\.app)/Contents/MacOS/[^/]+$").unwrap());
    re.captures(&executable_path)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_generates_plists_and_extracts_bundle_path() {
        assert_eq!(
            sh_set_services_sh_quote("/Applications/Ves'per.app".into()),
            "'/Applications/Ves'\\''per.app'"
        );
        let specs = sh_set_services_specs("/Applications/Vesper.app".into());
        assert_eq!(specs.len(), 2);
        let plist = sh_set_services_info_plist(specs[0].clone());
        assert!(plist.contains("<string>Send to Vesper</string>"));
        assert!(plist.contains("<key>NSSendFileTypes</key>"));
        let wflow = sh_set_services_document_wflow(specs[1].clone());
        assert!(wflow.contains("com.apple.Automator.text"));
        assert!(wflow.contains("&gt;"));
        assert_eq!(
            sh_set_services_app_bundle_path(
                "/Applications/Vesper.app/Contents/MacOS/Vesper".into()
            ),
            Some("/Applications/Vesper.app".into())
        );
        assert!(sh_set_services_app_bundle_path("/usr/local/bin/vesper".into()).is_none());
    }
}
