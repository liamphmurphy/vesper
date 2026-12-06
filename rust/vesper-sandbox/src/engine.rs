use std::cell::RefCell;
use std::path::Path;

use boa_engine::builtins::promise::PromiseState;
use boa_engine::context::ContextBuilder;
use boa_engine::module::{ModuleLoader, ModuleRequest, Referrer};
use boa_engine::object::builtins::JsPromise;
use boa_engine::{
    Context, JsArgs, JsError, JsNativeError, JsResult, JsValue, NativeFunction, Script, Source,
    js_string,
};

use crate::protocol::ErrorKind;

const PRELUDE: &str = include_str!("prelude.js");
const SCRIPT_FILE: &str = "run_script.js";
const SCRIPT_PREFIX: &str = "__vesper_run(async () => {";
const SCRIPT_SUFFIX: &str = "\n})";

/// Default call-stack recursion limit. Allows ~200 nested script calls while
/// cleanly catching unbounded recursion before overflowing the native stack.
pub const DEFAULT_RECURSION_LIMIT: usize = 250;

pub trait HostBridge {
    fn call(&mut self, name: &str, args_json: &str) -> Result<i64, String>;
    fn wait(&mut self) -> Result<String, String>;
    fn log(&mut self, line: &str);
}

thread_local! {
    static ACTIVE_BRIDGE: RefCell<Option<Box<dyn HostBridge>>> = RefCell::new(None);
}

struct BridgeGuard;

impl BridgeGuard {
    fn install(bridge: Box<dyn HostBridge>) -> Self {
        ACTIVE_BRIDGE.with(|slot| {
            *slot.borrow_mut() = Some(bridge);
        });
        Self
    }
}

impl Drop for BridgeGuard {
    fn drop(&mut self) {
        ACTIVE_BRIDGE.with(|slot| {
            *slot.borrow_mut() = None;
        });
    }
}

fn with_bridge<R>(f: impl FnOnce(&mut dyn HostBridge) -> R) -> JsResult<R> {
    ACTIVE_BRIDGE.with(|slot| {
        let mut borrow = slot.borrow_mut();
        match borrow.as_deref_mut() {
            Some(b) => Ok(f(b)),
            None => Err(JsNativeError::error()
                .with_message("sandbox host bridge is not active")
                .into()),
        }
    })
}

/// Module loader that refuses every `import()` at the engine level so scripts
/// can never read files or load external modules, while allowing normal
/// strings/identifiers containing the word "import".
struct DenyModuleLoader;

impl ModuleLoader for DenyModuleLoader {
    async fn load_imported_module(
        self: std::rc::Rc<Self>,
        _referrer: Referrer,
        _request: ModuleRequest,
        _context: &RefCell<&mut Context>,
    ) -> JsResult<boa_engine::Module> {
        Err(JsNativeError::typ()
            .with_message("run_script can't import modules")
            .into())
    }
}

fn host_call(_this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let name = args
        .get_or_undefined(0)
        .to_string(ctx)?
        .to_std_string_escaped();
    let args_json = args
        .get_or_undefined(1)
        .to_string(ctx)?
        .to_std_string_escaped();

    let res = with_bridge(|b| b.call(&name, &args_json))?;
    match res {
        Ok(id) => Ok(JsValue::from(id as f64)),
        Err(msg) => Err(JsNativeError::error().with_message(msg).into()),
    }
}

fn host_wait(_this: &JsValue, _args: &[JsValue], _ctx: &mut Context) -> JsResult<JsValue> {
    let res = with_bridge(|b| b.wait())?;
    match res {
        Ok(raw) => Ok(JsValue::from(js_string!(raw))),
        Err(msg) => Err(JsNativeError::error().with_message(msg).into()),
    }
}

fn host_log(_this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let line = args
        .get_or_undefined(0)
        .to_string(ctx)?
        .to_std_string_escaped();
    with_bridge(|b| b.log(&line))?;
    Ok(JsValue::undefined())
}

#[derive(Debug, PartialEq, Eq)]
pub enum ExecOutcome {
    Done(String),
    Error { kind: ErrorKind, message: String },
}

pub fn execute(
    code: &str,
    tools: &[String],
    recursion_limit: usize,
    bridge: Box<dyn HostBridge>,
) -> ExecOutcome {
    let _guard = BridgeGuard::install(bridge);

    let loader = std::rc::Rc::new(DenyModuleLoader);
    let mut ctx = match ContextBuilder::new().module_loader(loader).build() {
        Ok(c) => c,
        Err(e) => {
            return ExecOutcome::Error {
                kind: ErrorKind::Runtime,
                message: format!("build js context: {e}"),
            };
        }
    };

    let limit = if recursion_limit == 0 {
        DEFAULT_RECURSION_LIMIT
    } else {
        recursion_limit
    };
    // Add modest headroom for prelude + async wrapper frames so user code can
    // recurse up to ~`limit` calls while catching unbounded recursion cleanly.
    ctx.runtime_limits_mut()
        .set_recursion_limit(limit.saturating_add(16));

    let tools_json = match serde_json::to_string(tools) {
        Ok(s) => s,
        Err(e) => {
            return ExecOutcome::Error {
                kind: ErrorKind::Runtime,
                message: format!("encode tools list: {e}"),
            };
        }
    };

    if let Err(e) = register_host_globals(&mut ctx, &tools_json) {
        return ExecOutcome::Error {
            kind: ErrorKind::Runtime,
            message: format_js_error(&e, &mut ctx),
        };
    }

    if let Err(e) = ctx.eval(Source::from_bytes(PRELUDE.as_bytes())) {
        return ExecOutcome::Error {
            kind: ErrorKind::Runtime,
            message: format!("load prelude: {}", format_js_error(&e, &mut ctx)),
        };
    }

    let wrapped = format!("{SCRIPT_PREFIX}{code}{SCRIPT_SUFFIX}");
    let source = Source::from_bytes(wrapped.as_bytes()).with_path(Path::new(SCRIPT_FILE));
    let script = match Script::parse(source, None, &mut ctx) {
        Ok(s) => s,
        Err(e) => {
            return ExecOutcome::Error {
                kind: ErrorKind::Syntax,
                message: format_syntax_error(&e, &mut ctx),
            };
        }
    };

    let eval_val = match script.evaluate(&mut ctx) {
        Ok(v) => v,
        Err(e) => return classify_runtime_error(&e, &mut ctx),
    };

    if let Err(e) = ctx.run_jobs() {
        return classify_runtime_error(&e, &mut ctx);
    }

    let Some(obj) = eval_val.as_object() else {
        return ExecOutcome::Error {
            kind: ErrorKind::Runtime,
            message: "sandbox driver did not return a promise".to_string(),
        };
    };
    let Ok(promise) = JsPromise::from_object(obj.clone()) else {
        return ExecOutcome::Error {
            kind: ErrorKind::Runtime,
            message: "sandbox driver did not return a promise".to_string(),
        };
    };

    match promise.state() {
        PromiseState::Fulfilled(v) => match v.to_string(&mut ctx) {
            Ok(s) => ExecOutcome::Done(s.to_std_string_escaped()),
            Err(e) => classify_runtime_error(&e, &mut ctx),
        },
        PromiseState::Rejected(reason) => {
            let err = JsError::from_opaque(reason);
            classify_runtime_error(&err, &mut ctx)
        }
        PromiseState::Pending => ExecOutcome::Error {
            kind: ErrorKind::Runtime,
            message: "the script is awaiting something no tool call will settle".to_string(),
        },
    }
}

fn register_host_globals(ctx: &mut Context, tools_json: &str) -> JsResult<()> {
    ctx.register_global_builtin_callable(
        js_string!("__vesper_call"),
        2,
        NativeFunction::from_fn_ptr(host_call),
    )?;
    ctx.register_global_builtin_callable(
        js_string!("__vesper_wait"),
        0,
        NativeFunction::from_fn_ptr(host_wait),
    )?;
    ctx.register_global_builtin_callable(
        js_string!("__vesper_log"),
        1,
        NativeFunction::from_fn_ptr(host_log),
    )?;
    ctx.register_global_property(
        js_string!("__vesper_tools"),
        JsValue::from(js_string!(tools_json)),
        boa_engine::property::Attribute::CONFIGURABLE
            | boa_engine::property::Attribute::WRITABLE
            | boa_engine::property::Attribute::ENUMERABLE,
    )?;
    Ok(())
}

fn classify_runtime_error(err: &JsError, ctx: &mut Context) -> ExecOutcome {
    let raw = err.to_string();
    let lower = raw.to_ascii_lowercase();
    if lower.contains("runtimelimiterror")
        || lower.contains("recursive calls")
        || lower.contains("recursion limit")
        || lower.contains("maximum call stack")
        || lower.contains("stack size")
    {
        return ExecOutcome::Error {
            kind: ErrorKind::Recursion,
            message: "the sandbox stopped after recursion deeper than about 250 calls; use a loop instead".to_string(),
        };
    }

    ExecOutcome::Error {
        kind: ErrorKind::Runtime,
        message: format_js_error(err, ctx),
    }
}

fn format_syntax_error(err: &JsError, ctx: &mut Context) -> String {
    let text = format_js_error(err, ctx);
    if let Some(line) = extract_boa_line_col(&text)
        && !text.contains(&format!("(line {line})"))
    {
        return format!("{text} (line {line})");
    }
    text
}

fn format_js_error(err: &JsError, ctx: &mut Context) -> String {
    let mut base = err.to_string();
    if let Ok(opaque) = err.try_native(ctx) {
        let msg = opaque.to_string();
        if !msg.is_empty() {
            base = msg;
        }
    }
    let mut script_line = None;
    if let Ok(opaque_val) = err.clone().into_opaque(ctx)
        && let Some(obj) = opaque_val.as_object()
        && let Ok(stack_val) = obj.get(js_string!("stack"), ctx)
        && let Some(stack_str) = stack_val.as_string()
    {
        let stack = stack_str.to_std_string_escaped();
        script_line = extract_script_line(&stack);
    }
    if script_line.is_none() {
        script_line = extract_script_line(&base);
    }
    if script_line.is_none() {
        script_line = extract_boa_line_col(&base);
    }

    let first_line = base.lines().next().unwrap_or(&base).trim();
    let cleaned = strip_trailing_location(first_line);
    if let Some(line) = script_line
        && !cleaned.contains(&format!("(line {line})"))
    {
        return format!("{cleaned} (line {line})");
    }
    cleaned.to_string()
}

fn strip_trailing_location(s: &str) -> &str {
    let s = s.trim();
    let s = s.strip_suffix(" (native)").unwrap_or(s);
    if let Some(idx) = s.rfind(&format!(" ({SCRIPT_FILE}:"))
        && s.ends_with(')')
    {
        return &s[..idx];
    }
    s
}

fn extract_script_line(text: &str) -> Option<usize> {
    let idx = text.find(SCRIPT_FILE)?;
    let after = &text[idx + SCRIPT_FILE.len()..];
    let after = after.strip_prefix(':')?;
    let digits: String = after.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse().ok()
}

fn extract_boa_line_col(text: &str) -> Option<usize> {
    // Matches `at line 2, col 10` or `line 2:10`
    let lower = text.to_ascii_lowercase();
    let idx = lower.find("line ")?;
    let after = &lower[idx + 5..];
    let digits: String = after.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MockBridge {
        logs: Vec<String>,
        calls: Vec<(String, String)>,
        pending: Vec<(i64, String, String)>,
        allowed: Vec<String>,
    }

    impl MockBridge {
        fn new(allowed: &[&str]) -> Self {
            Self {
                logs: Vec::new(),
                calls: Vec::new(),
                pending: Vec::new(),
                allowed: allowed.iter().map(|s| s.to_string()).collect(),
            }
        }
    }

    impl HostBridge for MockBridge {
        fn call(&mut self, name: &str, args_json: &str) -> Result<i64, String> {
            if !self.allowed.iter().any(|a| a == name) {
                return Err(format!(
                    "tools.{name} isn't available in run_script, which can call only the read-only tools search_tools lists; call any other tool directly"
                ));
            }
            let id = self.calls.len() as i64;
            self.calls.push((name.to_string(), args_json.to_string()));
            self.pending
                .push((id, name.to_string(), args_json.to_string()));
            Ok(id)
        }

        fn wait(&mut self) -> Result<String, String> {
            let drained = std::mem::take(&mut self.pending);
            let results: Vec<serde_json::Value> = drained
                .into_iter()
                .map(|(id, tool, args_raw)| {
                    let args: serde_json::Value =
                        serde_json::from_str(&args_raw).unwrap_or(serde_json::Value::Null);
                    serde_json::json!({
                        "id": id,
                        "ok": true,
                        "value": { "tool": tool, "args": args }
                    })
                })
                .collect();
            Ok(serde_json::to_string(&results).unwrap())
        }

        fn log(&mut self, line: &str) {
            self.logs.push(line.to_string());
        }
    }

    #[test]
    fn runs_async_tools_and_returns_json() {
        let out = execute(
            r#"
            const page = await tools.read_page({ ref: "Notes/A" });
            return { tool: page.tool, ref: page.args.ref };
            "#,
            &["read_page".to_string()],
            DEFAULT_RECURSION_LIMIT,
            Box::new(MockBridge::new(&["read_page"])),
        );
        assert_eq!(
            out,
            ExecOutcome::Done(r#"{"tool":"read_page","ref":"Notes/A"}"#.to_string())
        );
    }

    #[test]
    fn allows_word_import_in_strings_while_blocking_dynamic_import() {
        let ok = execute(
            r#"return { query: "import vault" };"#,
            &[],
            DEFAULT_RECURSION_LIMIT,
            Box::new(MockBridge::new(&[])),
        );
        assert_eq!(
            ok,
            ExecOutcome::Done(r#"{"query":"import vault"}"#.to_string())
        );

        let blocked = execute(
            r#"const std = await import('qjs:std'); return std;"#,
            &[],
            DEFAULT_RECURSION_LIMIT,
            Box::new(MockBridge::new(&[])),
        );
        match blocked {
            ExecOutcome::Error { message, .. } => {
                assert!(
                    message.to_ascii_lowercase().contains("import"),
                    "unexpected error message: {message}"
                );
            }
            other => panic!("expected import error, got {other:?}"),
        }
    }

    #[test]
    fn catches_unbounded_recursion_and_allows_200() {
        let ok = execute(
            "const f = (n) => (n === 0 ? 0 : f(n - 1) + 1); return f(200);",
            &[],
            DEFAULT_RECURSION_LIMIT,
            Box::new(MockBridge::new(&[])),
        );
        assert_eq!(ok, ExecOutcome::Done("200".to_string()));

        let boom = execute(
            "const f = (n) => f(n + 1) + 1; return f(0);",
            &[],
            DEFAULT_RECURSION_LIMIT,
            Box::new(MockBridge::new(&[])),
        );
        match boom {
            ExecOutcome::Error { kind, message } => {
                assert_eq!(kind, ErrorKind::Recursion);
                assert!(message.contains("recursion deeper than about 250 calls"));
            }
            other => panic!("expected recursion error, got {other:?}"),
        }
    }

    #[test]
    fn reports_syntax_and_runtime_line_numbers() {
        let syn = execute(
            "const a = 1;\nreturn {{",
            &[],
            DEFAULT_RECURSION_LIMIT,
            Box::new(MockBridge::new(&[])),
        );
        match syn {
            ExecOutcome::Error { kind, message } => {
                assert_eq!(kind, ErrorKind::Syntax);
                assert!(message.contains("(line 2)"), "got: {message}");
            }
            other => panic!("expected syntax error, got {other:?}"),
        }

        let rt = execute(
            "const a = 1;\n\nnull.y;",
            &[],
            DEFAULT_RECURSION_LIMIT,
            Box::new(MockBridge::new(&[])),
        );
        match rt {
            ExecOutcome::Error { kind, message } => {
                assert_eq!(kind, ErrorKind::Runtime);
                assert!(
                    message.contains("TypeError")
                        && message.contains("null")
                        && message.contains("(line 3)"),
                    "got: {message}"
                );
            }
            other => panic!("expected runtime error, got {other:?}"),
        }

        let thrown = execute(
            "const a = 1;\n\nthrow new Error('boom');",
            &[],
            DEFAULT_RECURSION_LIMIT,
            Box::new(MockBridge::new(&[])),
        );
        match thrown {
            ExecOutcome::Error { kind, message } => {
                assert_eq!(kind, ErrorKind::Runtime);
                assert!(
                    message.contains("boom") && message.contains("(line 3)"),
                    "got: {message}"
                );
            }
            other => panic!("expected runtime error, got {other:?}"),
        }
    }
}
