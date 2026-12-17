//! Asking a running .NET program what it has compiled.
//!
//! A program says all of it when it ends by itself. One that is ended does
//! not: .NET 10 stops at once when it is asked to. Every .NET program listens
//! on a socket of its own in the temporary folder though, which is what
//! Microsoft's own tools use, and answers there in a tenth of a second.

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::{Duration, Instant};

const MAGIC: &[u8; 14] = b"DOTNET_IPC_V1\0";
/// Nobody's list of methods is longer. It is all held in memory.
const LONGEST: u64 = 1 << 30;

/// Everything a process has compiled so far, as a trace to be read.
pub fn compiled(process: u32, within: Duration) -> Result<Vec<u8>, String> {
    let started = Instant::now();
    let path = socket(process).ok_or("it does not listen, or is not a .NET program")?;
    let connect = || -> std::io::Result<UnixStream> {
        let left = within.saturating_sub(started.elapsed()).max(Duration::from_millis(1));
        let stream = UnixStream::connect(&path)?;
        stream.set_read_timeout(Some(left))?;
        stream.set_write_timeout(Some(left))?;
        Ok(stream)
    };
    let failed = |error: std::io::Error| format!("it did not answer: {error}");

    // Start listening to it and stop again. What there is, is said at the end
    // of that, so one thing has to be asked for and it may be a small one.
    let mut question = Vec::new();
    question.extend(64u32.to_le_bytes());
    question.extend(1u32.to_le_bytes());
    question.push(1);
    question.extend(1u32.to_le_bytes());
    question.extend(8u64.to_le_bytes());
    question.extend(4u32.to_le_bytes());
    question.extend(text("Microsoft-Windows-DotNETRuntime"));
    question.extend(text(""));
    let mut said = connect().map_err(failed)?;
    said.write_all(&message(3, &question)).map_err(failed)?;
    let session = answer(&mut said).map_err(failed)?;

    let mut stop = connect().map_err(failed)?;
    stop.write_all(&message(1, &session)).map_err(failed)?;
    let mut trace = Vec::new();
    said.take(LONGEST).read_to_end(&mut trace).map_err(failed)?;
    Ok(trace)
}

fn socket(process: u32) -> Option<PathBuf> {
    let name = format!("dotnet-diagnostic-{process}-");
    std::fs::read_dir(std::env::temp_dir())
        .ok()?
        .flatten()
        .find(|entry| {
            let file = entry.file_name();
            file.to_str().is_some_and(|file| file.starts_with(&name) && file.ends_with("-socket"))
        })
        .map(|entry| entry.path())
}

/// One of the commands about traces, which are its second set.
fn message(command: u8, content: &[u8]) -> Vec<u8> {
    let length = (MAGIC.len() + 6 + content.len()) as u16;
    let mut message = MAGIC.to_vec();
    message.extend(length.to_le_bytes());
    message.extend([2, command, 0, 0]);
    message.extend(content);
    message
}

fn text(text: &str) -> Vec<u8> {
    let units: Vec<u16> = text.encode_utf16().chain([0]).collect();
    let length = (units.len() as u32).to_le_bytes();
    length.into_iter().chain(units.into_iter().flat_map(u16::to_le_bytes)).collect()
}

/// What it calls the session it started.
fn answer(stream: &mut UnixStream) -> std::io::Result<[u8; 8]> {
    let mut header = [0; 20];
    stream.read_exact(&mut header)?;
    if !header.starts_with(MAGIC) || header[16..18] != [0xff, 0] {
        return Err(std::io::Error::other("it refused"));
    }
    let mut session = [0; 8];
    stream.read_exact(&mut session)?;
    Ok(session)
}
