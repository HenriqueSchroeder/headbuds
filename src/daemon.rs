//! The hub: owns all state and connects clients to the buds.

use std::collections::HashMap;
use std::fs;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::Result;
use signal_hook::consts::{SIGINT, SIGTERM};
use signal_hook::iterator::Signals;

use crate::action::Actions;
use crate::api::{Message, Request};
use crate::bluetooth;
use crate::config::{self, Config};
use crate::gesture::{Detector, Gesture};
use crate::link::{self, Demand, LinkEvent, LinkState};
use crate::pose::{Mount, Quat, Reference};
use crate::server::{self, ClientEvent, ClientId, Outbox};

/// How often to check whether a gesture ended while the buds are quiet.
const TICK: Duration = Duration::from_millis(100);

enum Event {
    Client(ClientId, ClientEvent),
    Link(LinkEvent),
    Tick,
    Shutdown,
}

pub fn run() -> Result<()> {
    let config = Config::load()?;
    let (events, inbox) = channel();
    let mut signals = Signals::new([SIGINT, SIGTERM])?;
    let shutdown = events.clone();
    thread::spawn(move || {
        if signals.forever().next().is_some() {
            let _ = shutdown.send(Event::Shutdown);
        }
    });
    let dial = move || bluetooth::dial(config.address);
    let actions = Actions::new(config.gestures);
    serve(&config::socket_path()?, config::calibration_path()?, actions, dial, events, &inbox)
}

fn serve(
    socket: &Path,
    calibration: PathBuf,
    actions: Actions,
    dial: impl FnMut() -> Result<Option<UnixStream>> + Send + 'static,
    events: Sender<Event>,
    inbox: &Receiver<Event>,
) -> Result<()> {
    let mount = config::load_calibration(&calibration)?;
    let listener = server::bind(socket)?;
    let demand = Arc::new(Demand::new());

    let clients = events.clone();
    thread::spawn(move || {
        server::accept(&listener, move |id, event| {
            let _ = clients.send(Event::Client(id, event));
        });
    });
    let link = {
        let demand = demand.clone();
        thread::spawn(move || {
            link::run(&demand, dial, |event| {
                let _ = events.send(Event::Link(event));
            });
        })
    };

    let mut hub = Hub::new(demand.clone(), mount, calibration, actions);
    hub.update_demand();
    loop {
        match hub.next_event(inbox) {
            Event::Client(id, event) => hub.on_client(id, event),
            Event::Link(event) => hub.on_link(event),
            Event::Tick => hub.on_tick(hub.now()),
            Event::Shutdown => break,
        }
    }

    // Joining gives the link time to put the buds' settings back.
    demand.exit();
    let _ = link.join();
    fs::remove_file(socket)?;
    Ok(())
}

struct Client {
    outbox: Outbox,
    watching: bool,
}

struct Hub {
    clients: HashMap<ClientId, Client>,
    demand: Arc<Demand>,
    link: LinkState,
    mount: Option<Mount>,
    calibration: PathBuf,
    latest: Option<Quat>,
    reference: Option<Reference>,
    actions: Actions,
    detector: Detector,
    started: Instant,
}

impl Hub {
    fn new(demand: Arc<Demand>, mount: Option<Mount>, calibration: PathBuf, actions: Actions) -> Self {
        Self {
            clients: HashMap::new(),
            demand,
            link: LinkState::Idle,
            mount,
            calibration,
            latest: None,
            reference: None,
            actions,
            detector: Detector::default(),
            started: Instant::now(),
        }
    }

    fn next_event(&self, inbox: &Receiver<Event>) -> Event {
        if self.link == LinkState::Streaming {
            match inbox.recv_timeout(TICK) {
                Ok(event) => event,
                Err(RecvTimeoutError::Timeout) => Event::Tick,
                Err(RecvTimeoutError::Disconnected) => Event::Shutdown,
            }
        } else {
            inbox.recv().unwrap_or(Event::Shutdown)
        }
    }

    fn now(&self) -> f64 {
        self.started.elapsed().as_secs_f64()
    }

    fn on_client(&mut self, id: ClientId, event: ClientEvent) {
        match event {
            ClientEvent::Opened(outbox) => {
                self.clients.insert(id, Client { outbox, watching: false });
            }
            ClientEvent::Request(request) => {
                let reply = match request {
                    Ok(request) => self.handle(id, request).unwrap_or_else(|e| error(format!("{e:#}"))),
                    Err(e) => error(e),
                };
                self.send(&reply, |client_id, _| client_id == id);
            }
            ClientEvent::Closed => {
                self.clients.remove(&id);
            }
        }
        self.update_demand();
    }

    fn handle(&mut self, id: ClientId, request: Request) -> Result<Message> {
        match request {
            Request::Watch => {
                if let Some(client) = self.clients.get_mut(&id) {
                    client.watching = true;
                }
                return Ok(Message::Link { state: self.link });
            }
            Request::Status => {
                return Ok(Message::Status {
                    link: self.link,
                    watchers: self.watchers(),
                    gestures: self.actions.len(),
                    calibrated: self.mount.is_some(),
                });
            }
            Request::Center => {
                let Some(q) = self.latest else {
                    return Ok(error("the sensor is off, nothing to center"));
                };
                self.center(q);
            }
            Request::Calibrate { ahead, down } => {
                let mount = Mount::calibrate(ahead, down)?;
                config::save_calibration(&self.calibration, mount)?;
                self.mount = Some(mount);
                self.detector.reset();
                self.center(ahead);
            }
        }
        Ok(Message::Ok)
    }

    fn on_link(&mut self, event: LinkEvent) {
        match event {
            LinkEvent::State(state) => {
                if state != LinkState::Streaming {
                    // The buds pick a new heading on every start, so the old center is useless.
                    self.latest = None;
                    self.reference = None;
                    self.detector.reset();
                }
                if state != self.link {
                    self.link = state;
                    self.broadcast(&Message::Link { state });
                }
            }
            LinkEvent::Orientation(q) => self.on_orientation(self.now(), q),
        }
        self.update_demand();
    }

    fn on_orientation(&mut self, t: f64, q: Quat) {
        self.latest = Some(q);
        let reference = match self.reference {
            Some(reference) => reference,
            None => self.center(q),
        };
        let gesture = self.detector.push(t, q, self.mount.unwrap_or_default());
        self.broadcast(&Message::Pose { angles: reference.angles(q), q: reference.relative(q), raw: q });
        self.on_gesture(gesture);
    }

    fn on_tick(&mut self, t: f64) {
        let gesture = self.detector.tick(t, self.mount.unwrap_or_default());
        self.on_gesture(gesture);
    }

    fn on_gesture(&mut self, gesture: Option<Gesture>) {
        if let Some(name) = gesture {
            self.broadcast(&Message::Gesture { name });
            self.actions.run(name);
        }
    }

    fn center(&mut self, ahead: Quat) -> Reference {
        *self.reference.insert(Reference::new(ahead, self.mount.unwrap_or_default()))
    }

    fn watchers(&self) -> usize {
        self.clients.values().filter(|c| c.watching).count()
    }

    fn update_demand(&self) {
        self.demand.set_streaming(self.watchers() > 0 || self.actions.len() > 0);
    }

    fn broadcast(&mut self, message: &Message) {
        self.send(message, |_, client| client.watching);
    }

    /// Never blocks: a client whose queue is full loses its connection.
    fn send(&mut self, message: &Message, to: impl Fn(ClientId, &Client) -> bool) {
        let mut line = match serde_json::to_string(message) {
            Ok(line) => line,
            Err(e) => return eprintln!("cannot serialize {message:?}: {e}"),
        };
        line.push('\n');
        let line: Arc<str> = line.into();
        self.clients.retain(|&id, client| !to(id, client) || client.outbox.try_send(line.clone()).is_ok());
    }
}

fn error(message: impl Into<String>) -> Message {
    Message::Error { message: message.into() }
}

#[cfg(test)]
mod tests;
