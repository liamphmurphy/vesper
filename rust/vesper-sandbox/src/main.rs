mod allocator;
mod engine;
mod protocol;

use std::io::{self, BufRead, BufReader, Write};

use allocator::CappedAllocator;
use engine::{ExecOutcome, HostBridge};
use protocol::{ErrorKind, HostMsg, SandboxMsg};

#[global_allocator]
static ALLOC: CappedAllocator = CappedAllocator::new();

struct StdioBridge {
    reader: BufReader<io::Stdin>,
    writer: io::BufWriter<io::Stdout>,
}

impl StdioBridge {
    fn new(reader: BufReader<io::Stdin>, writer: io::BufWriter<io::Stdout>) -> Self {
        Self { reader, writer }
    }

    fn send(&mut self, msg: &SandboxMsg<'_>) -> Result<(), String> {
        serde_json::to_writer(&mut self.writer, msg).map_err(|e| format!("encode msg: {e}"))?;
        self.writer
            .write_all(b"\n")
            .and_then(|()| self.writer.flush())
            .map_err(|e| format!("write stdout: {e}"))
    }

    fn recv(&mut self) -> Result<HostMsg, String> {
        let mut line = String::new();
        let n = self
            .reader
            .read_line(&mut line)
            .map_err(|e| format!("read stdin: {e}"))?;
        if n == 0 {
            return Err("host closed stdin".to_string());
        }
        serde_json::from_str(&line).map_err(|e| format!("decode host msg: {e}"))
    }
}

impl HostBridge for StdioBridge {
    fn call(&mut self, name: &str, args_json: &str) -> Result<i64, String> {
        self.send(&SandboxMsg::Call {
            name,
            args: args_json,
        })?;
        match self.recv()? {
            HostMsg::CallAck { id } => Ok(id),
            HostMsg::CallErr { error } => Err(error),
            other => Err(format!("unexpected host reply to call: {other:?}")),
        }
    }

    fn wait(&mut self) -> Result<String, String> {
        self.send(&SandboxMsg::Wait)?;
        match self.recv()? {
            HostMsg::WaitRes { results_json } => Ok(results_json),
            other => Err(format!("unexpected host reply to wait: {other:?}")),
        }
    }

    fn log(&mut self, line: &str) {
        let _ = self.send(&SandboxMsg::Log { line });
    }
}

fn write_final(msg: &SandboxMsg<'_>) {
    let mut out = io::BufWriter::new(io::stdout());
    let _ = serde_json::to_writer(&mut out, msg);
    let _ = out.write_all(b"\n");
    let _ = out.flush();
}

fn main() {
    let mut reader = BufReader::new(io::stdin());
    let mut init_line = String::new();
    match reader.read_line(&mut init_line) {
        Ok(0) => {
            write_final(&SandboxMsg::Error {
                kind: ErrorKind::Runtime,
                message: "missing init message on stdin",
            });
            std::process::exit(1);
        }
        Ok(_) => {}
        Err(e) => {
            let msg = format!("read init: {e}");
            write_final(&SandboxMsg::Error {
                kind: ErrorKind::Runtime,
                message: &msg,
            });
            std::process::exit(1);
        }
    }

    let init: HostMsg = match serde_json::from_str(&init_line) {
        Ok(m) => m,
        Err(e) => {
            let msg = format!("invalid init message: {e}");
            write_final(&SandboxMsg::Error {
                kind: ErrorKind::Runtime,
                message: &msg,
            });
            std::process::exit(1);
        }
    };

    let HostMsg::Init {
        code,
        tools,
        memory_limit_bytes,
        recursion_limit,
    } = init
    else {
        write_final(&SandboxMsg::Error {
            kind: ErrorKind::Runtime,
            message: "first message must be init",
        });
        std::process::exit(1);
    };

    // Arm the process heap budget after parsing init so startup overhead doesn't
    // eat into the script's allowance.
    ALLOC.arm_budget(memory_limit_bytes);

    let bridge = StdioBridge::new(reader, io::BufWriter::new(io::stdout()));
    match engine::execute(&code, &tools, recursion_limit, Box::new(bridge)) {
        ExecOutcome::Done(value) => {
            write_final(&SandboxMsg::Done { value: &value });
        }
        ExecOutcome::Error { kind, message } => {
            write_final(&SandboxMsg::Error {
                kind,
                message: &message,
            });
        }
    }
}
