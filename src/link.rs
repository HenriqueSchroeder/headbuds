//! Keeps the head tracking stream running while someone wants it.

use std::io::{ErrorKind, Read, Write};
use std::os::unix::net::UnixStream;
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde::Serialize;

use crate::pose::Quat;
use crate::protocol::{Control, Decoder, Frame, SpatialSettings};

const RETRY: Duration = Duration::from_secs(3);
const POLL: Duration = Duration::from_millis(250);
const KEEP_ALIVE: Duration = Duration::from_secs(2);
const STATUS_TIMEOUT: Duration = Duration::from_secs(5);
const LINGER: Duration = Duration::from_millis(300);
/// A still head sends one sample per second, so a longer silence means the stream stopped.
const SILENCE: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LinkState {
    /// Nobody needs the sensor.
    Idle,
    /// The buds are not connected to this computer, or refused the channel.
    Waiting,
    Streaming,
}

#[derive(Debug, Clone, Copy)]
pub enum LinkEvent {
    State(LinkState),
    Orientation(Quat),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Want {
    Nothing,
    Stream,
    Exit,
}

/// Tells the link thread whether the sensor is needed.
pub struct Demand {
    want: Mutex<Want>,
    changed: Condvar,
}

impl Demand {
    pub fn new() -> Self {
        Self { want: Mutex::new(Want::Nothing), changed: Condvar::new() }
    }

    pub fn set_streaming(&self, streaming: bool) {
        self.set(if streaming { Want::Stream } else { Want::Nothing });
    }

    pub fn exit(&self) {
        self.set(Want::Exit);
    }

    fn set(&self, want: Want) {
        *self.lock() = want;
        self.changed.notify_all();
    }

    fn get(&self) -> Want {
        *self.lock()
    }

    fn lock(&self) -> MutexGuard<'_, Want> {
        self.want.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn wait_while(&self, want: Want, timeout: Option<Duration>) -> Want {
        let guard = self.lock();
        match timeout {
            Some(timeout) => {
                let result = self.changed.wait_timeout_while(guard, timeout, |w| *w == want);
                *result.unwrap_or_else(PoisonError::into_inner).0
            }
            None => {
                let result = self.changed.wait_while(guard, |w| *w == want);
                *result.unwrap_or_else(PoisonError::into_inner)
            }
        }
    }
}

/// Runs until [`Demand::exit`]. `dial` returns `None` while the buds are away.
pub fn run(
    demand: &Demand,
    mut dial: impl FnMut() -> Result<Option<UnixStream>>,
    mut emit: impl FnMut(LinkEvent),
) {
    let mut last_error = String::new();
    loop {
        match demand.get() {
            Want::Exit => return,
            Want::Nothing => {
                emit(LinkEvent::State(LinkState::Idle));
                demand.wait_while(Want::Nothing, None);
                continue;
            }
            Want::Stream => {}
        }
        let result = dial().and_then(|stream| match stream {
            Some(stream) => session(&stream, demand, &mut emit),
            None => Ok(()),
        });
        match result {
            Ok(()) => last_error.clear(),
            Err(error) => {
                let error = format!("{error:#}");
                if error != last_error {
                    eprintln!("buds link: {error}");
                    last_error = error;
                }
            }
        }
        if demand.get() == Want::Stream {
            emit(LinkEvent::State(LinkState::Waiting));
            demand.wait_while(Want::Stream, Some(RETRY));
        }
    }
}

fn session(stream: &UnixStream, demand: &Demand, emit: &mut impl FnMut(LinkEvent)) -> Result<()> {
    stream.set_read_timeout(Some(POLL))?;
    let mut reader = FrameReader { stream, decoder: Decoder::default() };
    let original = read_settings(&mut reader)?;
    let result = stream_orientation(&mut reader, original, demand, emit);
    let restored = restore(&mut reader, original);
    result.and(restored)
}

fn restore(reader: &mut FrameReader, original: SpatialSettings) -> Result<()> {
    send(reader.stream, &Frame::control(Control::Detach))?;
    send(reader.stream, &Frame::set_spatial(original))?;
    // Closing right away can discard what the buds have not read yet.
    let deadline = Instant::now() + LINGER;
    while Instant::now() < deadline {
        reader.next()?;
    }
    Ok(())
}

/// The buds describe themselves right after connecting. Without that there is no way to put
/// their settings back, so nothing is changed.
fn read_settings(reader: &mut FrameReader) -> Result<SpatialSettings> {
    let deadline = Instant::now() + STATUS_TIMEOUT;
    while Instant::now() < deadline {
        if let Some(settings) = reader.next()?.and_then(|frame| frame.spatial_settings()) {
            return Ok(settings);
        }
    }
    bail!("the buds did not report their settings")
}

fn stream_orientation(
    reader: &mut FrameReader,
    original: SpatialSettings,
    demand: &Demand,
    emit: &mut impl FnMut(LinkEvent),
) -> Result<()> {
    let start = |stream: &UnixStream| {
        send(stream, &Frame::set_spatial(SpatialSettings { head_tracking: true, ..original }))?;
        send(stream, &Frame::control(Control::Attach))
    };
    start(reader.stream)?;
    let mut last_keep_alive = Instant::now();
    let mut last_sample = Instant::now();
    let mut announced = false;
    while demand.get() == Want::Stream {
        if let Some(q) = reader.next()?.and_then(|frame| frame.orientation()) {
            if !announced {
                emit(LinkEvent::State(LinkState::Streaming));
                announced = true;
            }
            emit(LinkEvent::Orientation(q));
            last_sample = Instant::now();
        }
        if last_keep_alive.elapsed() >= KEEP_ALIVE {
            send(reader.stream, &Frame::control(Control::KeepAlive))?;
            last_keep_alive = Instant::now();
        }
        if last_sample.elapsed() >= SILENCE {
            if announced {
                emit(LinkEvent::State(LinkState::Waiting));
                announced = false;
            }
            start(reader.stream)?;
            last_sample = Instant::now();
        }
    }
    Ok(())
}

fn send(mut stream: &UnixStream, frame: &Frame) -> Result<()> {
    stream.write_all(&frame.encode()).context("writing to the buds")
}

struct FrameReader<'a> {
    stream: &'a UnixStream,
    decoder: Decoder,
}

impl FrameReader<'_> {
    /// The next frame, or `None` if none completed within [`POLL`].
    fn next(&mut self) -> Result<Option<Frame>> {
        if let Some(frame) = self.decoder.next_frame() {
            return Ok(Some(frame));
        }
        let mut chunk = [0; 1024];
        match self.stream.read(&mut chunk) {
            Ok(0) => bail!("the buds closed the channel"),
            Ok(n) => {
                self.decoder.push(&chunk[..n]);
                Ok(self.decoder.next_frame())
            }
            Err(e)
                if matches!(
                    e.kind(),
                    ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
                ) =>
            {
                Ok(None)
            }
            Err(e) => Err(e).context("reading from the buds"),
        }
    }
}
