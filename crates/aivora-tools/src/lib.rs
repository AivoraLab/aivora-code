//! The 4 tools. Nothing runs them directly except through the gate
//! in aivora-agent; this crate only defines and executes.

use anyhow::{Context, Result};
use serde_json::json;

pub fn definitions() -> Vec<serde_json::Value> {
    vec![
        json!({"type":"function","function":{"name":"read","description":"Read a file as text",
            "parameters":{"type":"object","properties":{"path":{"type":"string"}},"required":["path"]}}}),
        json!({"type":"function","function":{"name":"write","description":"Write text to a file, creating parent folders",
            "parameters":{"type":"object","properties":{"path":{"type":"string"},"content":{"type":"string"}},"required":["path","content"]}}}),
        json!({"type":"function","function":{"name":"edit","description":"Replace one exact occurrence of old_text with new_text in a file",
            "parameters":{"type":"object","properties":{"path":{"type":"string"},"old_text":{"type":"string"},"new_text":{"type":"string"}},"required":["path","old_text","new_text"]}}}),
        json!({"type":"function","function":{"name":"bash","description":"Run a shell command (cmd on Windows, sh elsewhere) and return stdout plus stderr",
            "parameters":{"type":"object","properties":{"command":{"type":"string"}},"required":["command"]}}}),
    ]
}

const MAX_OUTPUT: usize = 32_000;

fn cap(mut s: String) -> String {
    if s.len() > MAX_OUTPUT {
        s.truncate(MAX_OUTPUT);
        s.push_str("\n[output truncated]");
    }
    s
}

pub fn execute(name: &str, args: &serde_json::Value) -> Result<String> {
    match name {
        "read" => {
            let path = args["path"].as_str().context("read needs path")?;
            Ok(cap(std::fs::read_to_string(path).context("read failed")?))
        }
        "write" => {
            let path = args["path"].as_str().context("write needs path")?;
            let content = args["content"].as_str().unwrap_or("");
            if let Some(parent) = std::path::Path::new(path).parent() {
                if !parent.as_os_str().is_empty() {
                    std::fs::create_dir_all(parent)?;
                }
            }
            std::fs::write(path, content).context("write failed")?;
            Ok(format!("wrote {}", path))
        }
        "edit" => {
            let path = args["path"].as_str().context("edit needs path")?;
            let old = args["old_text"].as_str().context("edit needs old_text")?;
            let new = args["new_text"].as_str().unwrap_or("");
            let text = std::fs::read_to_string(path).context("edit read failed")?;
            let count = text.matches(old).count();
            if count == 0 {
                anyhow::bail!("edit: old_text not found in {}", path);
            }
            if count > 1 {
                anyhow::bail!("edit: old_text matches {} times in {}, be more specific", count, path);
            }
            std::fs::write(path, text.replacen(old, new, 1)).context("edit write failed")?;
            Ok(format!("edited {}", path))
        }
        "bash" => {
            let command = args["command"].as_str().context("bash needs command")?;
            #[cfg(windows)]
            let output = std::process::Command::new("cmd").args(["/C", command]).output()?;
            #[cfg(not(windows))]
            let output = std::process::Command::new("sh").args(["-c", command]).output()?;
            let mut out = String::from_utf8_lossy(&output.stdout).to_string();
            let err = String::from_utf8_lossy(&output.stderr).to_string();
            if !err.is_empty() {
                out.push_str("\n[stderr]\n");
                out.push_str(&err);
            }
            out.push_str(&format!("\n[exit {}]", output.status.code().unwrap_or(-1)));
            Ok(cap(out))
        }
        _ => anyhow::bail!("unknown tool: {}", name),
    }
}
