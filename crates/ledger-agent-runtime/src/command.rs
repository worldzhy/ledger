use std::process::{Command, Output};

/// Runs a host command and collects its output.
pub fn output(binary: &str, args: &[String]) -> std::io::Result<Output> {
    Command::new(binary).args(args).output()
}

/// Decodes a captured byte stream and trims surrounding whitespace.
pub fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).trim().to_string()
}

/// Keeps the last `max_chars` characters of a string.
pub fn tail(text: &str, max_chars: usize) -> String {
    let count = text.chars().count();
    if count <= max_chars {
        return text.to_string();
    }
    text.chars().skip(count - max_chars).collect()
}
