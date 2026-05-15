use crate::state::TradeRecordData;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::sync::Mutex;

pub struct TradeStore {
    file: Mutex<File>,
}

impl TradeStore {
    pub fn new(path: &str) -> Self {
        let file = OpenOptions::new()
            .create(true).append(true).open(path)
            .expect("Failed to open trade store");
        Self { file: Mutex::new(file) }
    }

    /// Append a trade as a single JSON line (never blocks hot path).
    pub fn append(&self, trade: &TradeRecordData) {
        if let Ok(line) = serde_json::to_string(trade) {
            if let Ok(mut f) = self.file.lock() {
                let _ = writeln!(f, "{}", line);
            }
        }
    }
}
