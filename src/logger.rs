use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Write};
use std::sync::Mutex;

static LOG_FILE: Mutex<Option<BufWriter<File>>> = Mutex::new(None);

pub fn init_log(path: &str) {
    if let Ok(mut guard) = LOG_FILE.lock() {
        if let Ok(file) = OpenOptions::new().create(true).append(true).open(path) {
            *guard = Some(BufWriter::with_capacity(8192, file));
        }
    }
}

pub fn log_msg(tag: &str, msg: &str) {
    let now = crate::types::chrono_now();
    let line = format!("[{}] [{}] {}\n", now, tag, msg);
    
    // Print important messages to stdout too
    if tag == "EXEC" || tag == "JITO" || msg.contains("ERROR") || msg.contains("FATAL") {
        print!("{}", line);
    }
    
    if let Ok(mut guard) = LOG_FILE.lock() {
        if let Some(ref mut writer) = *guard {
            let _ = writer.write_all(line.as_bytes());
            // Flush every few writes for important messages
            if tag == "EXEC" || tag == "JITO" {
                let _ = writer.flush();
            }
        }
    }
}
