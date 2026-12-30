//! A local page that draws the head, as one more client of the socket.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, Shutdown, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result};

use crate::api::Request;
use crate::client::Client;

const PAGE: &str = include_str!("web.html");
const MAX_HEAD: u64 = 16 * 1024;
const MAX_CONNECTIONS: usize = 16;
const TIMEOUT: Duration = Duration::from_secs(10);

pub fn run(port: u16) -> Result<()> {
    let listener =
        TcpListener::bind((Ipv4Addr::LOCALHOST, port)).with_context(|| format!("abrindo a porta {port}"))?;
    let port = listener.local_addr()?.port();
    println!("http://127.0.0.1:{port}");
    let open = Arc::new(AtomicUsize::new(0));
    for stream in listener.incoming() {
        let stream = stream?;
        if open.fetch_add(1, Ordering::Relaxed) >= MAX_CONNECTIONS {
            open.fetch_sub(1, Ordering::Relaxed);
            continue;
        }
        let open = open.clone();
        thread::spawn(move || {
            // Errors here are browsers going away, which is how every stream ends.
            let _ = serve(&stream, port);
            open.fetch_sub(1, Ordering::Relaxed);
        });
    }
    Ok(())
}

fn serve(stream: &TcpStream, port: u16) -> Result<()> {
    stream.set_read_timeout(Some(TIMEOUT))?;
    stream.set_write_timeout(Some(TIMEOUT))?;
    let head = read_head(stream)?;
    match route(&head, port) {
        Route::Page => respond(stream, "200 OK", PAGE),
        Route::Stream => relay(stream),
        Route::Center => match Client::connect().and_then(|mut client| client.request(Request::Center)) {
            Ok(_) => respond(stream, "204 No Content", ""),
            Err(_) => respond(stream, "503 Service Unavailable", ""),
        },
        Route::Forbidden => respond(stream, "403 Forbidden", ""),
        Route::NotFound => respond(stream, "404 Not Found", ""),
    }
}

fn read_head(stream: &TcpStream) -> Result<Vec<String>> {
    let mut lines = vec![];
    for line in BufReader::new(stream.take(MAX_HEAD)).lines() {
        let line = line?;
        if line.is_empty() {
            break;
        }
        lines.push(line);
    }
    Ok(lines)
}

#[derive(Debug, PartialEq, Eq)]
enum Route {
    Page,
    Stream,
    Center,
    Forbidden,
    NotFound,
}

/// Any website can make the browser call this port, so requests have to come from this page:
/// a foreign `Host` is DNS rebinding and a foreign `Origin` is another site.
fn route(head: &[String], port: u16) -> Route {
    let header = |name: &str| {
        head.iter()
            .skip(1)
            .filter_map(|line| line.split_once(':'))
            .find_map(|(key, value)| key.eq_ignore_ascii_case(name).then(|| value.trim()))
    };
    let hosts = [format!("127.0.0.1:{port}"), format!("localhost:{port}")];
    let is_own_host = header("host").is_some_and(|host| hosts.iter().any(|h| h == host));
    let is_own_origin =
        |origin: &str| origin.strip_prefix("http://").is_some_and(|o| hosts.iter().any(|h| h == o));
    if !is_own_host || !header("origin").is_none_or(is_own_origin) {
        return Route::Forbidden;
    }
    match head.first().map(String::as_str).unwrap_or_default().split(' ').collect::<Vec<_>>()[..] {
        ["GET", "/", _] => Route::Page,
        ["GET", "/stream", _] => Route::Stream,
        ["POST", "/center", _] if header("origin").is_some() => Route::Center,
        ["POST", "/center", _] => Route::Forbidden,
        _ => Route::NotFound,
    }
}

fn respond(mut stream: &TcpStream, status: &str, body: &str) -> Result<()> {
    write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\
         X-Content-Type-Options: nosniff\r\nX-Frame-Options: DENY\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )?;
    Ok(())
}

/// Forwards the socket's events as server-sent events until either side goes away.
fn relay(mut stream: &TcpStream) -> Result<()> {
    let Ok(mut client) = Client::connect() else {
        return respond(stream, "503 Service Unavailable", "");
    };
    client.send(Request::Watch)?;
    stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n")?;
    // With the buds away there may be nothing to write, so a closed tab has to be noticed by reading.
    let (mut browser, socket) = (stream.try_clone()?, client.stream()?);
    browser.set_read_timeout(None)?;
    thread::spawn(move || {
        let _ = browser.read(&mut [0]);
        let _ = socket.shutdown(Shutdown::Both);
    });
    loop {
        write!(stream, "data: {}\n\n", client.next_line()?)?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn routed(request: &str, headers: &[&str]) -> Route {
        let head: Vec<String> =
            std::iter::once(request).chain(headers.iter().copied()).map(str::to_string).collect();
        route(&head, 8765)
    }

    #[test]
    fn serves_its_own_page() {
        let host = "Host: 127.0.0.1:8765";
        assert_eq!(routed("GET / HTTP/1.1", &[host]), Route::Page);
        assert_eq!(routed("GET /stream HTTP/1.1", &["host: localhost:8765"]), Route::Stream);
        let origin = "Origin: http://127.0.0.1:8765";
        assert_eq!(routed("POST /center HTTP/1.1", &[host, origin]), Route::Center);
        assert_eq!(routed("GET /../etc/passwd HTTP/1.1", &[host]), Route::NotFound);
        assert_eq!(routed("", &[host]), Route::NotFound);
    }

    #[test]
    fn refuses_other_sites() {
        let host = "Host: 127.0.0.1:8765";
        assert_eq!(routed("GET /stream HTTP/1.1", &["Host: evil.example:8765"]), Route::Forbidden);
        assert_eq!(routed("GET /stream HTTP/1.1", &[]), Route::Forbidden);
        assert_eq!(routed("GET /stream HTTP/1.1", &[host, "Origin: http://evil.example"]), Route::Forbidden);
        assert_eq!(routed("POST /center HTTP/1.1", &[host, "Origin: null"]), Route::Forbidden);
        assert_eq!(routed("POST /center HTTP/1.1", &[host]), Route::Forbidden);
    }
}
