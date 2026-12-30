//! Samsung's serial protocol: framing, and the few messages head tracking needs.

use crate::pose::Quat;

const SOM: u8 = 0xFD;
const EOM: u8 = 0xDD;
const LENGTH_MASK: u16 = 0x3FF;
/// Start marker, two header bytes and end marker.
const OVERHEAD: usize = 4;
/// Message id and checksum, the smallest length a header can declare.
const MIN_LENGTH: usize = 3;

const EXTENDED_STATUS: u8 = 97;
const SET_SPATIAL_AUDIO: u8 = 124;
const SPATIAL_AUDIO_DATA: u8 = 194;
const SPATIAL_AUDIO_CONTROL: u8 = 195;

const EVENT_ORIENTATION: u8 = 32;
const STATUS_SPATIAL_AUDIO: usize = 35;
const STATUS_HEAD_TRACKING: usize = 42;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub id: u8,
    pub payload: Vec<u8>,
}

/// The buds' own settings that streaming has to change, kept to be put back later.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpatialSettings {
    pub spatial_audio: bool,
    pub head_tracking: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Control {
    Attach = 0,
    Detach = 1,
    KeepAlive = 4,
}

impl Frame {
    /// The Buds4 generation takes two bytes here; older models take one.
    pub fn set_spatial(settings: SpatialSettings) -> Self {
        Self {
            id: SET_SPATIAL_AUDIO,
            payload: vec![settings.spatial_audio.into(), settings.head_tracking.into()],
        }
    }

    pub fn control(control: Control) -> Self {
        Self { id: SPATIAL_AUDIO_CONTROL, payload: vec![control as u8] }
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut body = vec![self.id];
        body.extend(&self.payload);
        let length = (body.len() + 2) as u16 & LENGTH_MASK;
        let mut out = vec![SOM];
        out.extend(length.to_le_bytes());
        out.extend(&body);
        out.extend(crc16(&body).to_le_bytes());
        out.push(EOM);
        out
    }

    /// The buds send `w, x, y, z` in a z-up world. Other open source clients read it as
    /// `x, y, z, w`, which leaks yaw into the other angles.
    pub fn orientation(&self) -> Option<Quat> {
        if self.id != SPATIAL_AUDIO_DATA || self.payload.first() != Some(&EVENT_ORIENTATION) {
            return None;
        }
        let raw = self.payload.get(1..9)?;
        let part = |i: usize| f64::from(i16::from_le_bytes([raw[i * 2], raw[i * 2 + 1]])) / 10_000.0;
        Quat::new(part(0), part(1), part(2), part(3))
    }

    pub fn spatial_settings(&self) -> Option<SpatialSettings> {
        if self.id != EXTENDED_STATUS {
            return None;
        }
        Some(SpatialSettings {
            spatial_audio: *self.payload.get(STATUS_SPATIAL_AUDIO)? == 1,
            head_tracking: *self.payload.get(STATUS_HEAD_TRACKING)? == 1,
        })
    }
}

/// Reassembles frames from arbitrary chunks and skips anything corrupt.
#[derive(Default)]
pub struct Decoder {
    buffer: Vec<u8>,
}

impl Decoder {
    pub fn push(&mut self, bytes: &[u8]) {
        self.buffer.extend(bytes);
    }

    pub fn next_frame(&mut self) -> Option<Frame> {
        loop {
            let Some(start) = self.buffer.iter().position(|&b| b == SOM) else {
                self.buffer.clear();
                return None;
            };
            self.buffer.drain(..start);
            if self.buffer.len() < OVERHEAD {
                return None;
            }
            let length = usize::from(u16::from_le_bytes([self.buffer[1], self.buffer[2]]) & LENGTH_MASK);
            if length < MIN_LENGTH {
                self.buffer.drain(..1);
                continue;
            }
            let total = length + OVERHEAD;
            if self.buffer.len() < total {
                return None;
            }
            let body = &self.buffer[3..total - 3];
            let crc = u16::from_le_bytes([self.buffer[total - 3], self.buffer[total - 2]]);
            if self.buffer[total - 1] != EOM || crc != crc16(body) {
                self.buffer.drain(..1);
                continue;
            }
            let frame = Frame { id: body[0], payload: body[1..].to_vec() };
            self.buffer.drain(..total);
            return Some(frame);
        }
    }
}

/// CRC-16/XMODEM.
fn crc16(bytes: &[u8]) -> u16 {
    bytes.iter().fold(0, |crc, &byte| {
        (0..8).fold(crc ^ (u16::from(byte) << 8), |crc, _| {
            if crc & 0x8000 != 0 { (crc << 1) ^ 0x1021 } else { crc << 1 }
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const ATTACH: [u8; 8] = [0xFD, 0x04, 0x00, 0xC3, 0x00, 0x07, 0x43, 0xDD];

    fn frames(chunks: &[&[u8]]) -> Vec<Frame> {
        let mut decoder = Decoder::default();
        let mut out = vec![];
        for chunk in chunks {
            decoder.push(chunk);
            out.extend(std::iter::from_fn(|| decoder.next_frame()));
        }
        out
    }

    #[test]
    fn encodes_the_bytes_the_buds_accepted() {
        assert_eq!(Frame::control(Control::Attach).encode(), ATTACH);
    }

    #[test]
    fn reassembles_split_frames_and_skips_noise() {
        let attach = Frame::control(Control::Attach);
        assert_eq!(frames(&[&[0x01], &ATTACH[..5], &ATTACH[5..]]), std::slice::from_ref(&attach));

        // A stray start marker hides what follows only until its bogus length is filled.
        let traffic = ATTACH.repeat(50);
        assert_eq!(frames(&[&[SOM], &traffic]), vec![attach; 50]);
    }

    #[test]
    fn rejects_corrupt_frames_and_recovers() {
        let mut corrupt = ATTACH;
        corrupt[4] = 1;
        assert_eq!(frames(&[&corrupt, &ATTACH]).len(), 1);
        assert!(frames(&[&[0xFD; 64]]).is_empty());
        assert!(frames(&[&[0xFD, 0, 0, 0, 0, 0, 0xDD]]).is_empty());
    }

    #[test]
    fn reads_orientation_as_w_first() {
        let mut payload = vec![32];
        for v in [10_000i16, 0, 0, 0] {
            payload.extend(v.to_le_bytes());
        }
        payload.push(0);
        let frame = Frame { id: 194, payload };
        assert_eq!(frame.orientation(), Quat::new(1.0, 0.0, 0.0, 0.0));
    }

    #[test]
    fn ignores_truncated_payloads() {
        assert_eq!(Frame { id: 194, payload: vec![32, 1] }.orientation(), None);
        assert_eq!(Frame { id: 194, payload: vec![32; 0] }.orientation(), None);
        assert_eq!(Frame { id: 97, payload: vec![0; 36] }.spatial_settings(), None);
    }

    #[test]
    fn reads_the_settings_to_restore() {
        let mut payload = vec![0; 62];
        payload[35] = 1;
        let settings = Frame { id: 97, payload }.spatial_settings().unwrap();
        assert_eq!(settings, SpatialSettings { spatial_audio: true, head_tracking: false });
        assert_eq!(Frame::set_spatial(settings).payload, [1, 0]);
    }
}
