# headbuds

Head tracking daemon for the Galaxy Buds4 Pro on Linux. It reads the head orientation from the
earbuds over Bluetooth and hands it to any program through a local socket.

It reports orientation only (turn, look up or down, tilt), not position. The sensor is on only
while a program is listening, and the buds' own settings are put back afterwards.

## Install

```sh
cargo install --locked --path .
```

The buds must be paired and connected to this computer through BlueZ.

## Command line

| Command | |
| --- | --- |
| `headbuds daemon` | run the service |
| `headbuds status` | sensor state and number of listeners |
| `headbuds watch` | print events, one JSON object per line |
| `headbuds center` | make the current pose "straight ahead" |
| `headbuds calibrate` | learn how the bud sits in the ear |

## Socket

`$XDG_RUNTIME_DIR/headbuds.sock` speaks one JSON object per line. Only the user who runs the
daemon can open it.

```sh
echo '{"cmd":"watch"}' | socat -t inf - UNIX-CONNECT:$XDG_RUNTIME_DIR/headbuds.sock
```

Requests: `watch`, `center`, `status` and `calibrate`. Events after `watch`:

```json
{"type":"link","state":"streaming"}
{"type":"pose","yaw":4.6,"pitch":-3.1,"roll":0.5,"q":[1,0,0,0],"raw":[1,0,0,0]}
```

- Angles are in degrees since the last center. Yaw is positive to the left, pitch down, roll
  towards the right ear.
- `q` is the same rotation as a `[w, x, y, z]` quaternion (x forward, y left, z up), and `raw` is
  what the buds sent.
- `state` is `idle`, `waiting` (buds not connected here) or `streaming`.
- Samples arrive at up to about 40 Hz while the head moves and once per second while it is still.
- A client that falls about six seconds behind is disconnected.

## Configuration

Optional, in `~/.config/headbuds/config.toml`. Restart the daemon after changing it.

```toml
# Only to choose between several buds, or to try another model.
address = "AA:BB:CC:DD:EE:FF"
```

## Development

`cargo test` runs the whole daemon against simulated buds that replay real recordings from
`tests/fixtures`. No Bluetooth is needed.
