//! `hoard mcp`: newline-delimited JSON-RPC on stdin/stdout. stdout carries only protocol
//! messages; logs go to stderr.

use std::io::{BufRead, Write};

use crate::compose::Services;

/// Serves until stdin closes.
pub fn run(svc: &Services) -> Result<(), String> {
    let mut out = std::io::stdout().lock();
    for line in std::io::stdin().lock().lines() {
        let line = line.map_err(|e| format!("stdin: {e}"))?;
        if line.trim().is_empty() {
            continue;
        }
        // Lazy takeover: if the indexer process exited, the next request makes this one it.
        svc.try_become_indexer();
        // The local Backend never awaits I/O, so a blocking poll loop is enough (no runtime).
        if let Some(reply) = pollster::block_on(hoard_core::mcp::handle(svc, &line)) {
            writeln!(out, "{reply}")
                .and_then(|()| out.flush())
                .map_err(|e| format!("stdout: {e}"))?;
        }
    }
    Ok(())
}
