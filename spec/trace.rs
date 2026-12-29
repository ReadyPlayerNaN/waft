//! Test-only NDJSON observations for the standalone Spock CLI.
use serde_json::{Value, json};
use std::io::Write;
use std::path::Path;

pub(super) struct Trace(Option<std::fs::File>);

impl Trace {
    pub(super) fn new(name: &str) -> Self {
        Self(std::env::var_os("SPOCK_TRACE_DIR").map(|dir| {
            std::fs::File::create(Path::new(&dir).join(format!("{name}.ndjson"))).expect("trace")
        }))
    }

    pub(super) fn record(&mut self, action: &str, args: Value, state: Value) {
        if let Some(file) = &mut self.0 {
            let mut line = json!({"state":state});
            if action != "init" {
                line["action"] = json!(action);
                line["args"] = args;
            }
            writeln!(file, "{line}").expect("write observation");
        }
    }
}
