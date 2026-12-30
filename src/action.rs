//! Commands the user's configuration ties to gestures.

use std::collections::{HashMap, HashSet};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;

use serde::Deserialize;

use crate::gesture::Gesture;

/// A program and its arguments, run as is: no shell, so nothing in it is interpreted.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(try_from = "Vec<String>")]
pub struct Argv {
    program: String,
    args: Vec<String>,
}

impl TryFrom<Vec<String>> for Argv {
    type Error = &'static str;

    fn try_from(argv: Vec<String>) -> Result<Self, Self::Error> {
        let mut argv = argv.into_iter();
        let program = argv.next().filter(|p| !p.is_empty()).ok_or("the command is empty")?;
        Ok(Self { program, args: argv.collect() })
    }
}

#[derive(Default)]
pub struct Actions {
    commands: HashMap<Gesture, Argv>,
    running: Arc<Mutex<HashSet<Gesture>>>,
}

impl Actions {
    pub fn new(commands: HashMap<Gesture, Argv>) -> Self {
        Self { commands, running: Arc::default() }
    }

    pub fn len(&self) -> usize {
        self.commands.len()
    }

    /// Starts the gesture's command, unless the previous one has not finished yet.
    pub fn run(&self, gesture: Gesture) {
        let Some(argv) = self.commands.get(&gesture) else { return };
        if !self.running.lock().unwrap_or_else(PoisonError::into_inner).insert(gesture) {
            eprintln!("{gesture:?}: the previous command is still running, skipped");
            return;
        }
        let mut command = Command::new(&argv.program);
        command.args(&argv.args).stdin(Stdio::null());
        let running = self.running.clone();
        thread::spawn(move || {
            match command.status() {
                Ok(status) if status.success() => {}
                Ok(status) => eprintln!("{gesture:?}: command ended with {status}"),
                Err(error) => eprintln!("{gesture:?}: cannot run {:?}: {error}", command.get_program()),
            }
            running.lock().unwrap_or_else(PoisonError::into_inner).remove(&gesture);
        });
    }
}
