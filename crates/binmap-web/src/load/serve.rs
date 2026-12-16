//! A web server for one folder, for as long as it is being measured.

use binmap_core::error::{Error, Result};
use std::io::{BufRead, BufReader, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

pub struct Server {
    address: SocketAddr,
    stopping: Arc<AtomicBool>,
}

impl Server {
    /// Serve `folder` to this machine only. `stand_in` is what `/` answers
    /// where the folder has no page of its own.
    pub fn start(folder: &Path, stand_in: Option<String>) -> Result<Self> {
        let failed = |error| Error::Other(format!("could not serve {}: {error}", folder.display()));
        let folder = folder.canonicalize().map_err(failed)?;
        let listener = TcpListener::bind("127.0.0.1:0").map_err(failed)?;
        let address = listener.local_addr().map_err(failed)?;
        let stopping = Arc::new(AtomicBool::new(false));
        let stop = Arc::clone(&stopping);
        std::thread::spawn(move || {
            for stream in listener.incoming().map_while(|stream| stream.ok()) {
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                let (folder, stand_in) = (folder.clone(), stand_in.clone());
                std::thread::spawn(move || answer(stream, &folder, stand_in.as_deref()));
            }
        });
        Ok(Self { address, stopping })
    }

    pub fn origin(&self) -> String {
        format!("http://{}", self.address)
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stopping.store(true, Ordering::Relaxed);
        // It is waiting for a connection, so give it one.
        let _ = TcpStream::connect(self.address);
    }
}

fn answer(mut stream: TcpStream, folder: &Path, stand_in: Option<&str>) {
    let Some((path, gzip)) = asked(&stream) else { return };
    let found = match stand_in.filter(|_| path == "/") {
        Some(page) => Some((page.as_bytes().to_vec(), "text/html; charset=utf-8")),
        None => file(folder, &path)
            .and_then(|path| std::fs::read(&path).ok().map(|body| (body, kind(&path)))),
    };
    let (status, (body, kind)) = match found {
        Some(found) => ("200 OK", found),
        None => ("404 Not Found", (Vec::new(), "text/plain")),
    };
    // Compressed the way nearly every server does it, and only what gains.
    let squeezed = (gzip && kind.contains("charset")).then(|| super::gzip(&body)).flatten();
    let encoding = if squeezed.is_some() { "Content-Encoding: gzip\r\n" } else { "" };
    let body = squeezed.unwrap_or(body);
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\n{encoding}\
         Cache-Control: no-store\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes()).and_then(|()| stream.write_all(&body));
    let _ = stream.shutdown(Shutdown::Write);
}

/// The path wanted, and whether it may be compressed.
fn asked(stream: &TcpStream) -> Option<(String, bool)> {
    let mut lines = BufReader::new(stream).lines().map_while(|line| line.ok());
    let first = lines.next()?;
    let mut words = first.split(' ');
    if words.next()? != "GET" {
        return None;
    }
    let path = words.next()?.split(['?', '#']).next()?.to_string();
    let gzip = lines
        .take_while(|line| !line.is_empty())
        .map(|line| line.to_ascii_lowercase())
        .filter(|line| line.starts_with("accept-encoding:"))
        .any(|line| line.contains("gzip"));
    Some((path, gzip))
}

/// The file a path names, if it is one inside the folder.
fn file(folder: &Path, path: &str) -> Option<PathBuf> {
    let wanted = folder.join(decoded(path)?.trim_start_matches('/'));
    let wanted = if wanted.is_dir() { wanted.join("index.html") } else { wanted };
    // A site addresses `/about` and has `about.html`.
    let wanted = if wanted.exists() { wanted } else { wanted.with_extension("html") };
    let wanted = wanted.canonicalize().ok()?;
    // After links and `..` are followed, so neither leads out of it.
    (wanted.starts_with(folder) && wanted.is_file()).then_some(wanted)
}

pub(crate) fn decoded(path: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(path.len());
    let mut rest = path.bytes();
    while let Some(byte) = rest.next() {
        bytes.push(match byte {
            b'%' => {
                let digits = [rest.next()?, rest.next()?];
                u8::from_str_radix(std::str::from_utf8(&digits).ok()?, 16).ok()?
            }
            other => other,
        });
    }
    String::from_utf8(bytes).ok()
}

/// Text has its character set, which is also how it is told from the rest.
fn kind(path: &Path) -> &'static str {
    match path.extension().and_then(|extension| extension.to_str()).unwrap_or_default() {
        "html" | "htm" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" | "map" | "webmanifest" => "application/json; charset=utf-8",
        "svg" => "image/svg+xml; charset=utf-8",
        "txt" | "xml" => "text/plain; charset=utf-8",
        "wasm" => "application/wasm",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "gif" => "image/gif",
        "ico" => "image/x-icon",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    fn get(server: &Server, path: &str) -> String {
        let mut stream = TcpStream::connect(server.address).unwrap();
        write!(stream, "GET {path} HTTP/1.1\r\n\r\n").unwrap();
        let mut answer = String::new();
        stream.read_to_string(&mut answer).unwrap();
        answer
    }

    #[test]
    fn it_serves_its_folder_and_nothing_outside_it() {
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("secret.txt"), "secret").unwrap();
        let folder = outside.path().join("site");
        std::fs::create_dir_all(folder.join("about us")).unwrap();
        std::fs::write(folder.join("index.html"), "home").unwrap();
        std::fs::write(folder.join("about us/index.html"), "about").unwrap();
        std::os::unix::fs::symlink(outside.path().join("secret.txt"), folder.join("link.txt"))
            .unwrap();

        let server = Server::start(&folder, None).unwrap();
        assert!(get(&server, "/").ends_with("home"));
        assert!(get(&server, "/about%20us/?x=1").ends_with("about"));
        for path in ["/../secret.txt", "/%2e%2e/secret.txt", "/link.txt", "/none"] {
            assert!(get(&server, path).starts_with("HTTP/1.1 404"), "{path}");
        }
    }

    #[test]
    fn a_folder_with_no_page_gets_the_stand_in() {
        let folder = tempfile::tempdir().unwrap();
        let server = Server::start(folder.path(), Some("made up".into())).unwrap();
        assert!(get(&server, "/").ends_with("made up"));
    }
}
