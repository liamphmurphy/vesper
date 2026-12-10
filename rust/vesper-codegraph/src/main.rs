use std::io::{self, BufRead, BufReader, Write};

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use rayon::prelude::*;

use vesper_codegraph::{
    GrepOptions, GrepResponse, ParseBatchResponse, PingResponse, Request, SUPPORTED_LANGUAGES,
    VERSION, parse_file, run_grep,
};

fn handle_request(line: &str, writer: &mut impl Write) -> io::Result<()> {
    let req: Request = match serde_json::from_str(line) {
        Ok(r) => r,
        Err(e) => {
            let resp = ParseBatchResponse {
                ok: false,
                error: Some(format!("invalid request json: {e}")),
                files: Vec::new(),
            };
            serde_json::to_writer(&mut *writer, &resp)?;
            writer.write_all(b"\n")?;
            return writer.flush();
        }
    };

    match req {
        Request::Ping => {
            let resp = PingResponse {
                ok: true,
                version: VERSION,
                languages: SUPPORTED_LANGUAGES,
            };
            serde_json::to_writer(&mut *writer, &resp)?;
        }
        Request::ParseBatch { files } => {
            let parsed = if files.len() >= 16 {
                files
                    .par_iter()
                    .map(|f| {
                        let bytes = BASE64.decode(&f.content_b64).unwrap_or_default();
                        parse_file(&f.path, &bytes)
                    })
                    .collect()
            } else {
                files
                    .iter()
                    .map(|f| {
                        let bytes = BASE64.decode(&f.content_b64).unwrap_or_default();
                        parse_file(&f.path, &bytes)
                    })
                    .collect()
            };
            let resp = ParseBatchResponse {
                ok: true,
                error: None,
                files: parsed,
            };
            serde_json::to_writer(&mut *writer, &resp)?;
        }
        Request::Grep {
            root,
            pattern,
            literal,
            case_insensitive,
            path_prefix,
            glob,
            max_hits,
        } => {
            let resp = match run_grep(&GrepOptions {
                root: &root,
                pattern: &pattern,
                literal,
                case_insensitive,
                path_prefix: &path_prefix,
                glob: &glob,
                max_hits,
            }) {
                Ok((hits, truncated)) => GrepResponse {
                    ok: true,
                    error: None,
                    hits,
                    truncated,
                },
                Err(err) => GrepResponse {
                    ok: false,
                    error: Some(err),
                    hits: Vec::new(),
                    truncated: false,
                },
            };
            serde_json::to_writer(&mut *writer, &resp)?;
        }
    }

    writer.write_all(b"\n")?;
    writer.flush()
}

fn main() {
    let serve = std::env::args().any(|a| a == "--serve");
    let mut reader = BufReader::new(io::stdin());
    let mut writer = io::BufWriter::new(io::stdout());
    let mut line = String::new();

    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) => break,
            Ok(_) => {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    if !serve {
                        break;
                    }
                    continue;
                }
                if handle_request(trimmed, &mut writer).is_err() {
                    break;
                }
                if !serve {
                    break;
                }
            }
            Err(_) => break,
        }
    }
}
