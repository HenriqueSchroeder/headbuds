//! What travels over the socket: one JSON object per line, both ways.

use serde::{Deserialize, Serialize};

use crate::gesture::Gesture;
use crate::link::LinkState;
use crate::pose::{Angles, Quat};

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case", deny_unknown_fields)]
pub enum Request {
    /// Subscribe to every event. Keeps the sensor on until the client disconnects.
    Watch,
    /// Make the current pose the new "straight ahead".
    Center,
    Status,
    /// Learn how the bud sits in the ear from raw poses looking ahead and looking down.
    Calibrate {
        ahead: Quat,
        down: Quat,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Message {
    Pose {
        #[serde(flatten)]
        angles: Angles,
        /// Rotation since the centred pose, in the head frame.
        q: Quat,
        /// As sent by the buds.
        raw: Quat,
    },
    Gesture {
        name: Gesture,
    },
    Link {
        state: LinkState,
    },
    Status {
        link: LinkState,
        watchers: usize,
        gestures: usize,
        calibrated: bool,
    },
    Ok,
    Error {
        message: String,
    },
}
