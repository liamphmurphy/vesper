use serde::{Deserialize, Serialize};

/// Messages sent from the Go host to `vesper-sandbox` over stdin (one JSON object per line).
#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum HostMsg {
    Init {
        code: String,
        tools: Vec<String>,
        #[serde(default)]
        memory_limit_bytes: usize,
        #[serde(default)]
        recursion_limit: usize,
    },
    CallAck {
        id: i64,
    },
    CallErr {
        error: String,
    },
    WaitRes {
        results_json: String,
    },
}

/// Messages sent from `vesper-sandbox` to the Go host over stdout (one JSON object per line).
#[derive(Debug, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SandboxMsg<'a> {
    Call { name: &'a str, args: &'a str },
    Wait,
    Log { line: &'a str },
    Done { value: &'a str },
    Error { kind: ErrorKind, message: &'a str },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorKind {
    Syntax,
    Runtime,
    Recursion,
}
