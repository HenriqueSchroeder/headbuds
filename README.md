# headbuds

Head tracking daemon for the Galaxy Buds4 Pro on Linux. It reads the head orientation from the
earbuds over Bluetooth and hands it to any program through a local socket.

It reports orientation only (turn, look up or down, tilt), not position. The sensor is on only
while a program is listening or a gesture is configured, and the buds' own settings are put back afterwards.

## Install

```sh
cargo install --locked --path .
```

The buds must be paired and connected to this computer through BlueZ. To start the daemon with the
desktop session:

```sh
install -Dm644 contrib/headbuds.service ~/.config/systemd/user/headbuds.service
systemctl --user enable --now headbuds
```

## Command line

| Command | |
| --- | --- |
| `headbuds daemon` | run the service |
| `headbuds status` | sensor state, listeners and configured gestures |
| `headbuds watch` | print events, one JSON object per line |
| `headbuds center` | make the current pose "straight ahead" |
| `headbuds calibrate` | learn how the bud sits in the ear |
| `headbuds web` | serve a page on 127.0.0.1:8765 that draws the head live |

## Socket

`$XDG_RUNTIME_DIR/headbuds.sock` speaks one JSON object per line. Only the user who runs the
daemon can open it.

```sh
echo '{"cmd":"watch"}' | socat -t inf - UNIX-CONNECT:$XDG_RUNTIME_DIR/headbuds.sock
```

Requests: `watch`, `center`, `status` and `calibrate`. Events after `watch`:

```json
{"type":"link","state":"streaming"}
{"type":"gesture","name":"yes"}
{"type":"pose","yaw":4.6,"pitch":-3.1,"roll":0.5,"q":[1,0,0,0],"raw":[1,0,0,0]}
```

- Angles are in degrees since the last center. Yaw is positive to the left, pitch down, roll
  towards the right ear.
- `q` is the same rotation as a `[w, x, y, z]` quaternion (x forward, y left, z up), and `raw` is
  what the buds sent.
- `state` is `idle`, `waiting` (no signal from the buds) or `streaming`.
- Samples arrive at up to about 40 Hz while the head moves and once per second while it is still.
- A client that falls about six seconds behind is disconnected.

## Gestures

| Name | Motion |
| --- | --- |
| `yes` | nod at least twice |
| `no` | shake to one side, the other, and back (60° or more in all) |
| `tilt_left`, `tilt_right` | ear towards the shoulder (25° or more) and back within 3 s |
| `look_left`, `look_right` | turn (35° or more) and back within 3 s |

`yes` and `no` are reported while the head is still moving, the others about a third of a second
after it is back in place. Looking aside is something
people do all the time, for example at a second monitor, so think twice before tying a command to
`look_*`.

## Configuration

Optional, in `~/.config/headbuds/config.toml`. Restart the daemon after changing it.

```toml
# Only to choose between several buds, or to try another model.
address = "AA:BB:CC:DD:EE:FF"

# Program and arguments, run directly and not through a shell.
[gestures]
yes = ["/home/me/.config/headbuds/play-pause"]
```

Any configured gesture keeps the sensor on whenever the buds are connected. `contrib/play-pause`
toggles the current media player.

## Development

`cargo test` runs the whole daemon against simulated buds that replay real recordings from
`tests/fixtures`. No Bluetooth is needed.
