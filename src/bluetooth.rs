//! Finding the buds through BlueZ and opening their serial channel.

use std::collections::HashMap;
use std::fmt;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::str::FromStr;
use std::time::Duration;

use anyhow::{Context, Result};
use serde::Deserialize;
use zbus::Connection;
use zbus::OwnedVariant;
use zbus::fdo::ObjectManagerProxy;

/// Bluetooth vendor and product id of the Buds4 Pro, the only model this was tested with.
const BUDS4_PRO: &str = "bluetooth:v0075pA013";
/// "GEARMANAGER" in the buds' service records.
const CHANNEL: u8 = 27;
const TIMEOUT: Duration = Duration::from_secs(8);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(try_from = "String")]
pub struct Address([u8; 6]);

impl FromStr for Address {
    type Err = &'static str;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        const INVALID: &str = "expected a Bluetooth address like AA:BB:CC:DD:EE:FF";
        let mut bytes = [0; 6];
        let mut parts = text.split(':');
        for byte in &mut bytes {
            let part = parts
                .next()
                .filter(|p| p.len() == 2 && p.bytes().all(|b| b.is_ascii_hexdigit()))
                .ok_or(INVALID)?;
            *byte = u8::from_str_radix(part, 16).map_err(|_| INVALID)?;
        }
        if parts.next().is_some() { Err(INVALID) } else { Ok(Self(bytes)) }
    }
}

impl TryFrom<String> for Address {
    type Error = &'static str;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        text.parse()
    }
}

impl fmt::Display for Address {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [a, b, c, d, e, g] = self.0;
        write!(f, "{a:02X}:{b:02X}:{c:02X}:{d:02X}:{e:02X}:{g:02X}")
    }
}

/// Opens the buds' channel, or returns `None` while they are not connected to this computer.
///
/// Dialing a disconnected device would make BlueZ pull the buds away from the phone, so the
/// connection state is always checked first.
pub fn dial(wanted: Option<Address>) -> Result<Option<UnixStream>> {
    let Some(address) =
        pollster::block_on(find_connected(wanted)).context("asking BlueZ for connected devices")?
    else {
        return Ok(None);
    };
    let stream = connect(address).with_context(|| format!("opening channel {CHANNEL} on {address}"))?;
    Ok(Some(stream))
}

async fn find_connected(wanted: Option<Address>) -> Result<Option<Address>> {
    let bus = Connection::system().await?;
    let objects = ObjectManagerProxy::new(&bus, "org.bluez", "/").await?.get_managed_objects().await?;
    for interfaces in objects.values() {
        let Some(device) = interfaces.get("org.bluez.Device1") else { continue };
        if device.get("Connected").and_then(|v| v.downcast_ref::<bool>().ok()) != Some(true) {
            continue;
        }
        let Some(address) = text(device, "Address").and_then(|a| a.parse().ok()) else { continue };
        let is_match = match wanted {
            Some(wanted) => wanted == address,
            None => text(device, "Modalias").is_some_and(|m| m.starts_with(BUDS4_PRO)),
        };
        if is_match {
            return Ok(Some(address));
        }
    }
    Ok(None)
}

fn text<'a>(device: &'a HashMap<String, OwnedVariant>, key: &str) -> Option<&'a str> {
    device.get(key)?.downcast_ref::<&str>().ok()
}

/// `struct sockaddr_rc` from the kernel's `net/bluetooth/rfcomm.h`; libc does not have it.
#[repr(C)]
struct RfcommAddress {
    family: libc::sa_family_t,
    address: [u8; 6],
    channel: u8,
}

fn connect(address: Address) -> io::Result<UnixStream> {
    const BTPROTO_RFCOMM: libc::c_int = 3;

    // SAFETY: plain syscall, the result is checked before use.
    let fd =
        unsafe { libc::socket(libc::AF_BLUETOOTH, libc::SOCK_STREAM | libc::SOCK_CLOEXEC, BTPROTO_RFCOMM) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `fd` was just created and has no other owner.
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    // UnixStream only issues generic socket calls, so it can carry any stream socket. It gives
    // safe reads, writes and timeouts, and lets the tests use a socket pair as the buds.
    let stream = UnixStream::from(fd);
    stream.set_write_timeout(Some(TIMEOUT))?;

    let mut bytes = address.0;
    bytes.reverse();
    let target =
        RfcommAddress { family: libc::AF_BLUETOOTH as libc::sa_family_t, address: bytes, channel: CHANNEL };
    // SAFETY: `target` is a valid sockaddr_rc that outlives the call, with its exact size.
    let result = unsafe {
        libc::connect(
            stream.as_raw_fd(),
            (&raw const target).cast(),
            size_of::<RfcommAddress>() as libc::socklen_t,
        )
    };
    if result < 0 { Err(io::Error::last_os_error()) } else { Ok(stream) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_only_full_addresses() {
        let address: Address = "aa:bb:cc:DD:EE:0F".parse().unwrap();
        assert_eq!(address.to_string(), "AA:BB:CC:DD:EE:0F");
        for bad in ["", "AA:BB:CC:DD:EE", "AA:BB:CC:DD:EE:0F:00", "AA:BB:CC:DD:EE:+A", "AA:BB:CC:DD:EE:GG"] {
            assert!(bad.parse::<Address>().is_err(), "{bad}");
        }
    }

    #[test]
    fn matches_the_kernel_struct_size() {
        assert_eq!(size_of::<RfcommAddress>(), 10);
    }
}
