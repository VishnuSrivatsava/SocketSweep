//! Desktop side of `DELETE_CHECKED` (additive capability `checked_delete_v1`,
//! protocol 6 / stream 2). Mirrors `engine/checked_delete.h`.

use crate::scan_store::{CheckedTarget, DeletePlan};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::{Duration, Instant};

const MAX_FRAME_BYTES: usize = 128 * 1024;
const MAX_BATCH_ENTRIES: usize = 128;

fn write_all_deadline(
    stream: &mut TcpStream,
    mut data: &[u8],
    timeout: Duration,
    mut on_first_write: impl FnMut(),
) -> Result<(), String> {
    let deadline = Instant::now() + timeout;
    let mut fired = false;
    while !data.is_empty() {
        let left = deadline
            .checked_duration_since(Instant::now())
            .filter(|d| !d.is_zero())
            .ok_or_else(|| "Daemon command timed out".to_string())?;
        stream
            .set_write_timeout(Some(left))
            .map_err(|e| e.to_string())?;
        match stream.write(data) {
            Ok(0) => return Err("Daemon command connection closed".into()),
            Ok(n) => {
                if !fired {
                    fired = true;
                    on_first_write();
                }
                data = &data[n..];
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(format!("Failed to send command to daemon: {e}")),
        }
    }
    Ok(())
}

fn write_frame(
    stream: &mut TcpStream,
    payload: &[u8],
    timeout: Duration,
    on_first_write: impl FnMut(),
) -> Result<(), String> {
    if payload.is_empty() || payload.len() > MAX_FRAME_BYTES {
        return Err("Checked delete frame exceeds limit".into());
    }
    let len = u32::try_from(payload.len())
        .map_err(|_| "Checked delete frame exceeds limit".to_string())?;
    let mut wire = Vec::with_capacity(4 + payload.len());
    wire.extend_from_slice(&len.to_be_bytes());
    wire.extend_from_slice(payload);
    write_all_deadline(stream, &wire, timeout, on_first_write)
}

fn read_json_line(stream: &mut TcpStream, timeout: Duration) -> Result<String, String> {
    let deadline = Instant::now() + timeout;
    let mut out = Vec::with_capacity(256);
    let mut byte = [0u8; 1];
    loop {
        let left = deadline
            .checked_duration_since(Instant::now())
            .filter(|d| !d.is_zero())
            .ok_or_else(|| "Daemon command timed out".to_string())?;
        stream
            .set_read_timeout(Some(left))
            .map_err(|e| e.to_string())?;
        match stream.read(&mut byte) {
            Ok(0) => {
                if out.is_empty() {
                    return Err("Daemon closed connection without replying".into());
                }
                break;
            }
            Ok(_) => {
                if byte[0] == b'\n' {
                    break;
                }
                if out.len() >= crate::MAX_COMMAND_RESPONSE_BYTES {
                    return Err("Daemon command response exceeds limit".into());
                }
                out.push(byte[0]);
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(format!("Failed to read daemon response: {e}")),
        }
    }
    String::from_utf8(out)
        .map(|text| text.trim().to_string())
        .map_err(|_| "Daemon returned invalid UTF-8 response".into())
}

fn expect_status(raw: &str, expected: &str) -> Result<(), String> {
    let value: serde_json::Value =
        serde_json::from_str(raw).map_err(|_| "Invalid deletion response".to_string())?;
    let status = value["status"].as_str().unwrap_or("");
    if status == expected {
        return Ok(());
    }
    Err(value["message"]
        .as_str()
        .unwrap_or("Checked deletion refused; rescan before trying again")
        .to_string())
}

fn format_nsec(nsec: Option<u32>) -> String {
    match nsec {
        Some(value) => value.to_string(),
        None => "-".into(),
    }
}

pub(crate) fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0xf) as usize] as char);
    }
    out
}

fn stream_dir_pass(
    stream: &mut TcpStream,
    root_id: u32,
    timeout: Duration,
    load_dir: &impl Fn(u32) -> Result<(Vec<String>, Vec<u32>), String>,
    mut on_first_write: impl FnMut(),
    final_expected: &str,
) -> Result<String, String> {
    let mut stack = vec![root_id];
    let mut fired = false;
    let mut fire = || {
        if !fired {
            fired = true;
            on_first_write();
        }
    };
    while let Some(dir_id) = stack.pop() {
        let (lines, subdirs) = load_dir(dir_id)?;
        let mut batch = String::new();
        let mut batch_count = 0usize;
        for line in lines {
            if line.len() > MAX_FRAME_BYTES {
                return Err("Checked delete entry exceeds frame limit".into());
            }
            if batch_count > 0
                && (batch_count == MAX_BATCH_ENTRIES || batch.len() + line.len() > MAX_FRAME_BYTES)
            {
                write_frame(stream, batch.as_bytes(), timeout, &mut fire)?;
                batch.clear();
                batch_count = 0;
            }
            batch.push_str(&line);
            batch_count += 1;
        }
        if batch_count > 0 {
            write_frame(stream, batch.as_bytes(), timeout, &mut fire)?;
        }
        write_frame(stream, b"E\n", timeout, &mut fire)?;
        // Push children in reverse so pop() visits them in exact pre-order DFS.
        for child_id in subdirs.into_iter().rev() {
            stack.push(child_id);
        }
        let reply = read_json_line(stream, timeout)?;
        if stack.is_empty() {
            expect_status(&reply, final_expected)?;
            return Ok(reply);
        }
        expect_status(&reply, "ok")?;
    }
    Err("Checked delete directory stack was empty".into())
}

pub(crate) fn send_at(
    address: SocketAddr,
    token: &str,
    plan: &DeletePlan,
    connect_timeout: Duration,
    io_timeout: Duration,
    load_dir: &impl Fn(u32) -> Result<(Vec<String>, Vec<u32>), String>,
    on_dispatch: &mut dyn FnMut(),
) -> Result<String, String> {
    let header = crate::command_payload(&format!("DELETE_CHECKED {}", plan.path), token)?;
    let mut stream = TcpStream::connect_timeout(&address, connect_timeout)
        .map_err(|e| format!("Cannot connect to daemon at {address}: {e}"))?;
    write_all_deadline(&mut stream, header.as_bytes(), connect_timeout, || {})?;

    match plan.target {
        CheckedTarget::File {
            size,
            mtime,
            mtime_nsec,
            dev,
            ino,
        } => {
            let spec = format!(
                "F {size} {mtime} {} {dev} {ino}\n",
                format_nsec(mtime_nsec)
            );
            write_frame(&mut stream, spec.as_bytes(), connect_timeout, || on_dispatch())?;
            read_json_line(&mut stream, io_timeout)
        }
        CheckedTarget::Directory {
            id,
            dev,
            ino,
            mtime,
            mtime_nsec,
            check_mtime,
            total_entries,
        } => {
            let spec = format!(
                "D {dev} {ino} {mtime} {} {} {total_entries}\n",
                format_nsec(mtime_nsec),
                u8::from(check_mtime)
            );
            write_frame(&mut stream, spec.as_bytes(), connect_timeout, || {})?;
            let ready = read_json_line(&mut stream, io_timeout)?;
            expect_status(&ready, "ok")?;
            // Pass 1 is read-only preflight: no unlinkat occurs before preflight_ok.
            stream_dir_pass(&mut stream, id, io_timeout, load_dir, || {}, "preflight_ok")?;
            // Pass 2 re-streams the entire manifest and begins removing entries.
            stream_dir_pass(&mut stream, id, io_timeout, load_dir, || on_dispatch(), "ok")
        }
    }
}
