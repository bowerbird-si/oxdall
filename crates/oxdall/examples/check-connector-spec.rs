//! Check converter drafts with the same TOML deserializer as the embedded app specs.

use std::{env, fs, process::ExitCode};

fn main() -> ExitCode {
    let mut paths = env::args_os().skip(1).peekable();
    if paths.peek().is_none() {
        eprintln!("usage: check-connector-spec DRAFT.toml [...]");
        return ExitCode::FAILURE;
    }
    for path in paths {
        let Ok(source) = fs::read_to_string(&path) else {
            eprintln!("{path:?}: could not read draft");
            return ExitCode::FAILURE;
        };
        if !oxdall::parsers::parse_connector_spec_toml(&source) {
            eprintln!("{path:?}: not an Oxdall connector spec");
            return ExitCode::FAILURE;
        }
    }
    ExitCode::SUCCESS
}
