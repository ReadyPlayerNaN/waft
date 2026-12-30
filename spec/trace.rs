//! Test-only NDJSON observations for the standalone Spock CLI.
use serde_json::{Map, Value};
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
            let mut fields = Map::new();
            fields.insert("state".into(), state);
            if action != "init" {
                fields.insert("action".into(), Value::from(action));
                fields.insert("args".into(), args);
            }
            writeln!(file, "{}", Value::Object(fields)).expect("write observation");
        }
    }
}
