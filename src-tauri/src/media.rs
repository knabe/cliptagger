//! Serves previews to the player over HTTP on Linux. `asset:` links did not play there on Ubuntu
//! 24.04, with or without Tauri's GStreamer plugin, and that plugin ignores the asset scope. Listens on 127.0.0.1 only, under a random path made for each launch,
//! and serves nothing but the open project's preview files.

use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const MAX_HEADER_BYTES: u64 = 16 * 1024;

type Folder = Arc<Mutex<Option<PathBuf>>>;

pub struct MediaServer {
    base: String,
    folder: Folder,
}

impl MediaServer {
    pub fn start() -> std::io::Result<MediaServer> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let port = listener.local_addr()?.port();
        let prefix = format!("/{}{}/", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple());
        let base = format!("http://127.0.0.1:{port}{prefix}");
        let folder = Folder::default();
        let shared = folder.clone();
        std::thread::Builder::new().name("media-server".into()).spawn(move || {
            for stream in listener.incoming().flatten() {
                let (prefix, folder) = (prefix.clone(), shared.clone());
                // The player drops connections whenever it seeks, so write errors are normal.
                let _ = std::thread::Builder::new().name("media".into()).spawn(move || {
                    let _ = answer(stream, &prefix, &folder);
                });
            }
        })?;
        Ok(MediaServer { base, folder })
    }

    /// What goes in front of a preview's file name to make its link.
    pub fn base(&self) -> &str {
        &self.base
    }

    /// Serve previews from this folder, and no longer from the one before.
    pub fn serve(&self, dir: &Path) {
        if let Ok(mut f) = self.folder.lock() {
            *f = Some(dir.to_path_buf());
        }
    }
}

/// `<video id>.mp4`, and nothing that could leave the folder.
fn is_preview_name(name: &str) -> bool {
    name.strip_suffix(".mp4").is_some_and(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
}

/// First and last byte asked for. `Err` when the range lies outside the file.
fn parse_range(value: &str, len: u64) -> Result<Option<(u64, u64)>, ()> {
    let Some((from, to)) = value.trim().strip_prefix("bytes=").and_then(|r| r.split_once('-')) else { return Ok(None) };
    let last = len.checked_sub(1).ok_or(())?;
    let (a, b) = match (from.parse::<u64>(), to.parse::<u64>()) {
        (Ok(a), Ok(b)) => (a, b.min(last)),
        (Ok(a), Err(_)) if to.is_empty() => (a, last),
        (Err(_), Ok(n)) if from.is_empty() => (len.saturating_sub(n), last),
        _ => return Ok(None), // not a form we know, such as several ranges: send the whole file
    };
    if a > b { Err(()) } else { Ok(Some((a, b))) }
}

fn answer(mut stream: TcpStream, prefix: &str, folder: &Folder) -> std::io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    let mut lines = BufReader::new(stream.try_clone()?.take(MAX_HEADER_BYTES)).lines();
    let first = lines.next().transpose()?.unwrap_or_default();
    let mut range = None;
    for line in lines {
        let line = line?;
        if line.is_empty() {
            break;
        }
        if let Some((k, v)) = line.split_once(':')
            && k.eq_ignore_ascii_case("range")
        {
            range = Some(v.to_owned());
        }
    }
    let mut words = first.split_whitespace();
    let (method, path) = (words.next().unwrap_or(""), words.next().unwrap_or(""));
    let empty = |stream: &mut TcpStream, status: &str, extra: &str| {
        write!(stream, "HTTP/1.1 {status}\r\n{extra}Content-Length: 0\r\nConnection: close\r\n\r\n")
    };
    if method != "GET" && method != "HEAD" {
        return empty(&mut stream, "405 Method Not Allowed", "");
    }
    let dir = folder.lock().ok().and_then(|f| f.clone());
    let file = path.strip_prefix(prefix).filter(|n| is_preview_name(n)).zip(dir).and_then(|(n, d)| File::open(d.join(n)).ok());
    let Some(mut file) = file else {
        return empty(&mut stream, "404 Not Found", "");
    };
    let len = file.metadata()?.len();
    let part = match range.as_deref().map_or(Ok(None), |r| parse_range(r, len)) {
        Ok(p) => p,
        Err(()) => return empty(&mut stream, "416 Range Not Satisfiable", &format!("Content-Range: bytes */{len}\r\n")),
    };
    let (status, from, size, extra) = match part {
        Some((a, b)) => ("206 Partial Content", a, b - a + 1, format!("Content-Range: bytes {a}-{b}/{len}\r\n")),
        None => ("200 OK", 0, len, String::new()),
    };
    write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: video/mp4\r\nContent-Length: {size}\r\nAccept-Ranges: bytes\r\n{extra}\
         Access-Control-Allow-Origin: tauri://localhost\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n"
    )?;
    if method == "GET" {
        file.seek(SeekFrom::Start(from))?;
        std::io::copy(&mut file.take(size), &mut stream)?;
    }
    stream.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ask(base: &str, path: &str, head: &str) -> (String, Vec<u8>) {
        let addr = base.strip_prefix("http://").unwrap().split('/').next().unwrap();
        let mut s = TcpStream::connect(addr).unwrap();
        write!(s, "{head} {path} HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
        let mut all = Vec::new();
        s.read_to_end(&mut all).unwrap();
        let cut = all.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        (String::from_utf8(all[..cut].to_vec()).unwrap(), all[cut + 4..].to_vec())
    }

    #[test]
    fn serves_only_previews_of_the_open_project_under_the_secret_path() {
        let d = tempfile::tempdir().unwrap();
        let (one, two) = (d.path().join("one"), d.path().join("two"));
        std::fs::create_dir_all(&one).unwrap();
        std::fs::create_dir_all(&two).unwrap();
        std::fs::write(one.join("ab-1.mp4"), b"0123456789").unwrap();
        std::fs::write(one.join("ab-1.partial"), b"no").unwrap();
        std::fs::write(d.path().join("secret.mp4"), b"no").unwrap();
        let m = MediaServer::start().unwrap();
        assert!(m.base().starts_with("http://127.0.0.1:"));
        let prefix = &m.base()[m.base().match_indices('/').nth(2).unwrap().0..];
        let get = |p: &str| ask(m.base(), p, "GET");
        assert!(get(&format!("{prefix}ab-1.mp4")).0.starts_with("HTTP/1.1 404"), "nothing is open yet");
        m.serve(&one);
        let (h, b) = get(&format!("{prefix}ab-1.mp4"));
        assert!(h.starts_with("HTTP/1.1 200") && b == b"0123456789", "{h}");
        let (h, b) = ask(m.base(), &format!("{prefix}ab-1.mp4"), "HEAD");
        assert!(h.contains("Content-Length: 10") && b.is_empty());
        for bad in ["/ab-1.mp4", "/", "/wrong/ab-1.mp4"] {
            assert!(get(bad).0.starts_with("HTTP/1.1 404"), "{bad}");
        }
        for bad in ["ab-1.partial", "../secret.mp4", "..%2Fsecret.mp4", "", ".mp4"] {
            assert!(get(&format!("{prefix}{bad}")).0.starts_with("HTTP/1.1 404"), "{bad}");
        }
        assert!(ask(m.base(), &format!("{prefix}ab-1.mp4"), "POST").0.starts_with("HTTP/1.1 405"));
        m.serve(&two);
        assert!(get(&format!("{prefix}ab-1.mp4")).0.starts_with("HTTP/1.1 404"), "the project was closed");
    }

    #[test]
    fn ranges() {
        assert_eq!(parse_range("bytes=0-", 10), Ok(Some((0, 9))));
        assert_eq!(parse_range("bytes=3-5", 10), Ok(Some((3, 5))));
        assert_eq!(parse_range("bytes=3-500", 10), Ok(Some((3, 9))));
        assert_eq!(parse_range("bytes=-4", 10), Ok(Some((6, 9))));
        assert_eq!(parse_range("bytes=10-", 10), Err(()));
        assert_eq!(parse_range("bytes=0-", 0), Err(()));
        assert_eq!(parse_range("bytes=0-1,4-5", 10), Ok(None));
        assert_eq!(parse_range("lines=1-2", 10), Ok(None));
    }
}
