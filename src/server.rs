//! The local socket: one reader and one writer thread per client.

use std::fs::{self, Permissions};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::Shutdown;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result, bail};

use crate::api::Request;

const MAX_CLIENTS: usize = 32;
const MAX_LINE: u64 = 4096;
/// About six seconds of poses. A client further behind than that is dropped.
const QUEUE: usize = 256;
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);

pub type ClientId = usize;
pub type Outbox = SyncSender<Arc<str>>;

#[derive(Debug)]
pub enum ClientEvent {
    Opened(Outbox),
    Request(Result<Request, String>),
    Closed,
}

pub fn bind(path: &Path) -> Result<UnixListener> {
    if UnixStream::connect(path).is_ok() {
        bail!("another headbuds daemon is already running");
    }
    if path.exists() {
        fs::remove_file(path).with_context(|| format!("removing stale {}", path.display()))?;
    }
    let listener = UnixListener::bind(path).with_context(|| format!("binding {}", path.display()))?;
    fs::set_permissions(path, Permissions::from_mode(0o600))?;
    Ok(listener)
}

pub fn accept(listener: &UnixListener, emit: impl Fn(ClientId, ClientEvent) + Clone + Send + 'static) {
    let open = Arc::new(AtomicUsize::new(0));
    for (id, stream) in listener.incoming().enumerate() {
        let stream = match stream {
            Ok(stream) => stream,
            Err(error) => {
                eprintln!("socket: {error}");
                thread::sleep(Duration::from_secs(1));
                continue;
            }
        };
        if open.fetch_add(1, Ordering::Relaxed) >= MAX_CLIENTS {
            open.fetch_sub(1, Ordering::Relaxed);
            continue;
        }
        let (emit, open) = (emit.clone(), open.clone());
        thread::spawn(move || {
            if let Err(error) = serve(&stream, |event| emit(id, event)) {
                eprintln!("client {id}: {error}");
            }
            emit(id, ClientEvent::Closed);
            open.fetch_sub(1, Ordering::Relaxed);
        });
    }
}

fn serve(stream: &UnixStream, emit: impl Fn(ClientEvent)) -> Result<()> {
    stream.set_write_timeout(Some(WRITE_TIMEOUT))?;
    let (outbox, queue) = sync_channel(QUEUE);
    let writer = stream.try_clone()?;
    thread::spawn(move || write_lines(writer, &queue));
    emit(ClientEvent::Opened(outbox));

    let mut reader = BufReader::new(stream);
    loop {
        let mut line = String::new();
        let n = reader.by_ref().take(MAX_LINE).read_line(&mut line)?;
        if n == 0 {
            return Ok(());
        }
        if n as u64 == MAX_LINE {
            bail!("line too long");
        }
        emit(ClientEvent::Request(serde_json::from_str(&line).map_err(|e| e.to_string())));
    }
}

/// Ends when the hub drops the outbox or the client stops reading, and then hangs up.
fn write_lines(mut stream: UnixStream, queue: &Receiver<Arc<str>>) {
    for line in queue {
        if stream.write_all(line.as_bytes()).is_err() {
            break;
        }
    }
    let _ = stream.shutdown(Shutdown::Both);
}
