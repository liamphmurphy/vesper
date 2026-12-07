//! `stacktrace`: an error and the frames that led to it. JSON, or a Go panic, Python traceback,
//! JavaScript error, Java/Kotlin exception or Swift crash pasted as is.

mod raw;
#[cfg(test)]
mod tests;

use super::json;
use crate::rich_blocks::RbError;

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbStacktrace {
    pub title: Option<String>,
    pub error: Option<String>,
    /// go, swift, python, javascript or java when read from raw text; whatever the block said
    /// otherwise.
    pub language: Option<String>,
    pub frames: Vec<RbStackFrame>,
}

#[derive(Debug, Clone, Default, PartialEq, uniffi::Record)]
pub struct RbStackFrame {
    pub function: Option<String>,
    pub file: Option<String>,
    pub line: Option<i64>,
    pub column: Option<i64>,
    pub in_app: bool,
    /// The source line, when the trace printed it (Python does).
    pub code: Option<String>,
    /// A "Caused by: …" heading that starts a new section of the trace at this frame.
    pub cause: Option<String>,
}

/// Parses a `stacktrace` fence body.
#[uniffi::export]
pub fn parse_rb_stacktrace(source: String) -> Result<RbStacktrace, RbError> {
    if !json::looks_like_json(&source) {
        return raw::parse(&source);
    }
    let obj = json::object(&source, "stacktrace")?;
    let language = json::string(&obj, &["language", "lang"]);
    let frames: Vec<RbStackFrame> = json::objects(&obj, &["frames"])
        .into_iter()
        .filter_map(|f| {
            let function = json::string(f, &["function", "name", "method"]);
            let file = json::string(f, &["file", "path", "filename"]);
            if function.is_none() && file.is_none() {
                return None;
            }
            let in_app = json::boolean(f, &["inApp", "in_app"]).unwrap_or_else(|| {
                !is_library_frame(
                    function.as_deref(),
                    file.as_deref(),
                    json::string(f, &["module"]).as_deref(),
                    language.as_deref(),
                )
            });
            Some(RbStackFrame {
                line: json::int(f, &["line", "lineno"]),
                column: json::int(f, &["column", "col", "colno"]),
                in_app,
                code: json::string(f, &["code", "source"]),
                cause: json::string(f, &["cause"]),
                function,
                file,
            })
        })
        .collect();
    if frames.is_empty() {
        return Err(RbError::invalid(
            "A stacktrace block needs frames, each with a function or file.",
        ));
    }
    Ok(RbStacktrace {
        title: json::string(&obj, &["title"]),
        error: json::string(&obj, &["error", "message", "exception"]),
        language,
        frames,
    })
}

/// Whether a frame belongs to a runtime, the standard library or a dependency: paths under the
/// Go root, `/usr/`, `node_modules`, `vendor/` or `site-packages` per the playbook, plus each
/// language's own tells (system images, `java.` packages, Node internals).
pub(crate) fn is_library_frame(
    function: Option<&str>,
    file: Option<&str>,
    module: Option<&str>,
    language: Option<&str>,
) -> bool {
    let lang = language.map(str::to_lowercase);
    if let Some(file) = file {
        // Go's root only (`/usr/local/go/src/` is under `/usr/`; Homebrew's `libexec/src`;
        // `sdk/go…` from `go install golang.org/dl`): a bare `/go/src/` is also GOPATH-mode
        // code and the `/go/src/app` workdir of Go's Docker images.
        const MARKERS: [&str; 12] = [
            "/usr/",
            "node_modules",
            "vendor/",
            "site-packages",
            "dist-packages",
            "/libexec/src/",
            "/pkg/mod/",
            "/sdk/go",
            "/lib/python",
            "<frozen",
            "/System/Library/",
            "/Applications/Xcode",
        ];
        if MARKERS.iter().any(|m| file.contains(m)) || file.starts_with("node:") {
            return true;
        }
        // Old Node's own `internal/modules/…`; anywhere else `internal/` is the person's
        // package (Go's convention).
        if file.starts_with("internal/")
            && lang
                .as_deref()
                .is_some_and(|l| ["javascript", "js", "node", "typescript", "ts"].contains(&l))
        {
            return true;
        }
    }
    if let Some(module) = module {
        let m = module.to_lowercase();
        const IMAGES: [&str; 12] = [
            "libswift",
            "libsystem",
            "libdyld",
            "libdispatch",
            "libobjc",
            "dyld",
            "foundation",
            "corefoundation",
            "swiftui",
            "appkit",
            "uikit",
            "xctest",
        ];
        if IMAGES.iter().any(|i| m.starts_with(i)) || m.ends_with(".dylib") {
            return true;
        }
    }
    if let Some(function) = function {
        const JAVA_PACKAGES: [&str; 16] = [
            "java.",
            "javax.",
            "jdk.",
            "sun.",
            "com.sun.",
            "kotlin.",
            "kotlinx.",
            "scala.",
            "org.junit.",
            "junit.",
            "org.springframework.",
            "org.apache.",
            "io.netty.",
            "android.",
            "androidx.",
            "dalvik.",
        ];
        if JAVA_PACKAGES.iter().any(|p| function.starts_with(p)) {
            return true;
        }
        // Go's standard library by name: in a Go trace even with a file, since a `-trimpath`
        // build prints `runtime/panic.go` with no Go root to recognize.
        if (lang.as_deref() == Some("go") || (lang.is_none() && file.is_none()))
            && ["runtime.", "testing.", "reflect.", "sync."]
                .iter()
                .any(|p| function.starts_with(p))
        {
            return true;
        }
    }
    false
}
