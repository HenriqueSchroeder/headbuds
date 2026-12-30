//! The whole daemon over a real socket, with a socket pair standing in for the buds.

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::sync::Mutex;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde_json::Value;
use tempfile::TempDir;

use super::*;
use crate::protocol::{Decoder, Frame};
use crate::recording;

const ATTACH: (u8, &[u8]) = (195, &[0]);
const DETACH: (u8, &[u8]) = (195, &[1]);

type Received = Arc<Mutex<Vec<Frame>>>;

struct Daemon {
    dir: TempDir,
    events: Sender<Event>,
    received: Received,
    thread: Option<JoinHandle<Result<()>>>,
}

impl Daemon {
    fn start() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let received = Received::default();
        let (events, inbox) = channel();
        let (socket, calibration) = (dir.path().join("s"), dir.path().join("state/calibration.json"));
        let buds = received.clone();
        let dial = move || {
            let (ours, theirs) = UnixStream::pair()?;
            let received = buds.clone();
            thread::spawn(move || fake_buds(theirs, &received));
            Ok(Some(ours))
        };
        let sender = events.clone();
        let path = socket.clone();
        let thread = thread::spawn(move || serve(&path, calibration, dial, sender, &inbox));
        wait_for(|| socket.exists());
        Self { dir, events, received, thread: Some(thread) }
    }

    fn connect(&self) -> Peer {
        let stream = UnixStream::connect(self.dir.path().join("s")).unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        Peer(BufReader::new(stream))
    }

    fn saw(&self, (id, payload): (u8, &[u8])) -> bool {
        self.received.lock().unwrap().iter().any(|f| f.id == id && f.payload == payload)
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.events.send(Event::Shutdown);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

struct Peer(BufReader<UnixStream>);

impl Peer {
    fn send(&mut self, line: &str) {
        self.0.get_mut().write_all(format!("{line}\n").as_bytes()).unwrap();
    }

    fn read(&mut self) -> Value {
        let mut line = String::new();
        self.0.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    }

    fn read_type(&mut self, kind: &str) -> Value {
        loop {
            let value = self.read();
            if value["type"] == kind {
                return value;
            }
        }
    }

    fn is_disconnected(&mut self) -> bool {
        let mut rest = vec![];
        self.0.read_to_end(&mut rest).is_ok()
    }
}

/// Reports 360 audio on and head tracking off, then replays a recording while attached.
fn fake_buds(mut stream: UnixStream, received: &Received) {
    let mut status = vec![0; 62];
    status[35] = 1;
    stream.write_all(&Frame { id: 97, payload: status }.encode()).unwrap();
    stream.set_read_timeout(Some(Duration::from_millis(5))).unwrap();
    let mut samples = recording::load("axes").into_iter().cycle();
    let mut decoder = Decoder::default();
    let mut attached = false;
    let mut chunk = [0; 256];
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => return,
            Ok(n) => decoder.push(&chunk[..n]),
            Err(_) => {}
        }
        while let Some(frame) = decoder.next_frame() {
            match (frame.id, frame.payload.as_slice()) {
                ATTACH => attached = true,
                DETACH => attached = false,
                _ => {}
            }
            received.lock().unwrap().push(frame);
        }
        // Batches keep the tests quick; the socket timeout cannot go below a few milliseconds.
        for _ in 0..if attached { 10 } else { 0 } {
            let [w, x, y, z]: [f64; 4] = samples.next().unwrap().q.into();
            let mut payload = vec![32];
            payload.extend([w, x, y, z].iter().flat_map(|v| ((v * 1e4).round() as i16).to_le_bytes()));
            payload.push(0);
            if stream.write_all(&Frame { id: 194, payload }.encode()).is_err() {
                return;
            }
        }
    }
}

fn wait_for(condition: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !condition() {
        assert!(Instant::now() < deadline, "timed out");
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn sensor_runs_only_while_watched_and_settings_are_restored() {
    let daemon = Daemon::start();
    let mut other = daemon.connect();
    other.send(r#"{"cmd":"status"}"#);
    assert_eq!(other.read()["link"], "idle");
    assert!(daemon.received.lock().unwrap().is_empty());

    let mut watcher = daemon.connect();
    watcher.send(r#"{"cmd":"watch"}"#);
    let pose = watcher.read_type("pose");
    assert!(pose["yaw"].is_f64() && pose["q"].is_array(), "{pose}");
    assert!(daemon.saw((124, &[1, 1])) && daemon.saw(ATTACH));

    drop(watcher);
    wait_for(|| daemon.saw(DETACH) && daemon.saw((124, &[1, 0])));
    wait_for(|| {
        let mut peer = daemon.connect();
        peer.send(r#"{"cmd":"status"}"#);
        peer.read()["link"] == "idle"
    });
}

#[test]
fn shutdown_restores_the_buds_and_removes_the_socket() {
    let daemon = Daemon::start();
    let mut watcher = daemon.connect();
    watcher.send(r#"{"cmd":"watch"}"#);
    watcher.read_type("pose");
    let socket = daemon.dir.path().join("s");
    let received = daemon.received.clone();
    drop(daemon);
    assert_eq!(received.lock().unwrap().last().unwrap().payload, [1, 0]);
    assert!(!socket.exists());
}

#[test]
fn center_zeroes_the_angles_only_when_there_is_a_pose() {
    let daemon = Daemon::start();
    let mut peer = daemon.connect();
    peer.send(r#"{"cmd":"center"}"#);
    assert_eq!(peer.read()["type"], "error");
    peer.send(r#"{"cmd":"watch"}"#);
    peer.read_type("pose");
    peer.send(r#"{"cmd":"center"}"#);
    peer.read_type("ok");
    assert!(peer.read_type("pose")["yaw"].as_f64().unwrap().abs() < 5.0);
}

#[test]
fn calibration_is_validated_and_survives_a_restart() {
    let daemon = Daemon::start();
    let path = daemon.dir.path().join("state/calibration.json");
    let mut peer = daemon.connect();
    peer.send(r#"{"cmd":"calibrate","ahead":[1,0,0,0],"down":[1,0,0,0]}"#);
    assert_eq!(peer.read()["type"], "error");
    assert!(!path.exists());

    let half = 20f64.to_radians();
    peer.send(&format!(
        r#"{{"cmd":"calibrate","ahead":[1,0,0,0],"down":[{},0,{},0]}}"#,
        half.cos(),
        half.sin()
    ));
    assert_eq!(peer.read()["type"], "ok");
    assert!(config::load_calibration(&path).unwrap().is_some());
}

#[test]
fn hostile_clients_get_an_error_or_lose_the_connection() {
    let daemon = Daemon::start();
    let mut peer = daemon.connect();
    for bad in
        ["", "nope", "[]", r#"{"cmd":"run"}"#, r#"{"cmd":"calibrate","ahead":[9,9,9,9],"down":[1,0,0,0]}"#]
    {
        peer.send(bad);
        assert_eq!(peer.read()["type"], "error", "{bad}");
    }

    let mut flood = daemon.connect();
    flood.send(&"x".repeat(4096));
    assert!(flood.is_disconnected());

    let mut deaf = daemon.connect();
    deaf.send(r#"{"cmd":"watch"}"#);
    let mut crowd: Vec<_> = (0..40).map(|_| daemon.connect()).collect();
    assert!(crowd.last_mut().unwrap().is_disconnected());

    peer.send(r#"{"cmd":"status"}"#);
    assert_eq!(peer.read_type("status")["watchers"], 1);
}

#[test]
fn a_client_that_stops_reading_does_not_hold_the_others() {
    let daemon = Daemon::start();
    let mut deaf = daemon.connect();
    let mut peer = daemon.connect();
    deaf.send(r#"{"cmd":"watch"}"#);
    peer.send(r#"{"cmd":"watch"}"#);
    for _ in 0..3000 {
        peer.read_type("pose");
    }
    peer.send(r#"{"cmd":"status"}"#);
    assert_eq!(peer.read_type("status")["watchers"], 1);
}

#[test]
fn only_the_owner_can_open_the_socket_and_only_one_daemon_runs() {
    let daemon = Daemon::start();
    let path = daemon.dir.path().join("s");
    wait_for(|| fs::metadata(&path).unwrap().permissions().mode() & 0o777 == 0o600);
    assert!(server::bind(&path).is_err());
}

#[test]
fn a_stale_socket_is_replaced() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("s");
    drop(server::bind(&path).unwrap());
    assert!(path.exists());
    assert!(server::bind(&path).is_ok());
}
