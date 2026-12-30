# Head tracking protocol

Notes on how the Galaxy Buds4 Pro report the head orientation, for anyone who wants to write their
own client. **Measured** marks what was confirmed on real Buds4 Pro for this project. The rest comes
from the projects credited at the end.

## Transport

The buds expose a serial port over Bluetooth Classic (RFCOMM).

| | |
| --- | --- |
| Service UUID | `2e73a4ad-332d-41fc-90e2-16bef06523f2` ("GEARMANAGER") |
| Channel | 27 (measured) |

Opening the channel to buds that are not connected makes BlueZ connect them, which can take them
away from a phone. Check the `Connected` property first.

Opening it again right after closing can fail with "device or resource busy" (measured). Trying again
a few seconds later works.

## Frames

```
FD  LL LL  ID  payload...  CC CC  DD
```

- `FD` and `DD` mark the start and the end.
- `LL LL` is little endian. The low 10 bits are the length of id, payload and checksum together.
  Higher bits flag responses and fragments.
- `CC CC` is CRC-16/XMODEM over id and payload, little endian.

For example, "attach" is `FD 04 00 C3 00 07 43 DD` (measured).

`FD` can also occur inside a payload, so a reader has to go by the length and the checksum, not by
searching for the next marker.

## Messages

| Id | Name | Payload |
| --- | --- | --- |
| 97 | extended status | sent by the buds on connection; byte 35 is 360 audio, byte 42 is head tracking |
| 124 | set spatial audio | `[360 audio, head tracking]` on Buds4, a single byte on older models |
| 194 | spatial data | event id, then its data |
| 195 | spatial control | 0 attach, 1 detach, 2 attached, 3 detached, 4 keep alive |

## Streaming

1. Connect and wait for message 97, to know which settings to put back later.
2. Send 124 with head tracking on, keeping the 360 audio value.
3. Send 195 with 0 (attach).
4. Send 195 with 4 (keep alive) every 2 seconds.
5. To stop, send 195 with 1 (detach) and 124 with the original values. Keep the channel open for a
   moment, or the buds may never read them.

## Orientation

Message 194 with event id 32 carries four little endian `i16` divided by 10000, and one more byte.
They are a unit quaternion (measured):

- **The order is `w, x, y, z`.** The clients credited below read it as `x, y, z, w`. That still
  gives a valid rotation, which hides the mistake, but turning the head then shows up as looking
  up or down as well.
- The world frame has z up, so turning the head is a rotation around z. Its heading starts
  somewhere arbitrary, so a client has to pick its own "straight ahead".
- The rate follows the motion: up to about 40 Hz while moving, one sample per second while still.
- There is no position, only rotation.

How the order was found: with a recording of turning left, looking down and tilting right, only
`w, x, y, z` puts the first one on the vertical axis and the other two on horizontal ones. That
recording is `tests/fixtures/axes.jsonl`, and `src/pose.rs` tests against it.

## From the earbud to the head

The bud sits in the ear at an angle, so its axes are not the head's. One constant vector, the
direction of the face in the bud's own frame, is enough to convert. `headbuds calibrate` derives it
from a single look down: that motion turns around the ear-to-ear axis, and the face points at a
right angle to both that axis and the vertical.

## Credits

- [GalaxyBudsClient](https://github.com/timschneeb/GalaxyBudsClient): message ids, status layout and
  the two-byte command of the Buds4.
- [BudsPro-Headtracking](https://github.com/timschneeb/BudsPro-Headtracking) and
  [galaxy-buds-head-tracking](https://github.com/fiqgant/galaxy-buds-head-tracking): the first
  demonstrations that this stream can be used outside Samsung's app.
