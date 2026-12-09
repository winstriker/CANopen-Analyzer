# CANopen Transceiver

A desktop app for Windows, macOS and Linux to talk to CANopen (CiA 301) devices, or to a built-in
emulated node when no hardware is attached. Written in Rust with [gpui](https://www.gpui.rs) and
[GPUI Kit](https://gpui-kit.com).

- **Master / Slave mode** (toolbar). As *Master* the app is an SDO client, NMT master and SYNC
  producer. As *Slave* it is itself a node with the chosen node-ID: boot-up, heartbeat, NMT state
  machine, SDO server, TPDO1/RPDO1. The *Dictionary* tab shows its live values and lets you edit them.
- **SDO**: read and write any object with expedited or segmented transfers. Values are encoded and
  decoded as UNSIGNED/INTEGER 8–64, REAL32/64, VISIBLE_STRING or OCTET_STRING (hex). Aborts show
  their CiA 301 meaning. Click a log row to reuse its object.
- **Cyclic SDO**: any number of reads and writes, each with its own period and switch. Numeric
  reads can be plotted over time.
- **PDO**: send RPDO/TPDO presets or any COB-ID once or cyclically. Received PDOs show their latest
  data, count and period; any byte range of a PDO can be plotted as unsigned, signed or float, in
  either byte order.
- **Network**: NMT commands to one node or all, SYNC once or cyclic, and a node list with state,
  last heartbeat and last EMCY.
- **Trace**: every frame, decoded by function code, with pause and follow. Error frames
  (EMCY with an error, SDO aborts) are highlighted. The filter window picks message IDs by node,
  direction, errors and data bytes.
- **Logging sessions**: menu → Start Logging Session… writes the frames that pass its own filter
  to a file until stopped; the status bar shows it while it runs.
- **Workspaces**: save and open the whole setup (connection, forms, cyclic jobs) as
  `.canworkspace` files. The current one is restored on the next start. Files from the Python
  version open as well.

## Run

```bash
cargo run --release
```

Linux needs the gpui build dependencies:
`sudo apt install pkg-config libfontconfig-dev libfreetype-dev libwayland-dev libxkbcommon-dev libxkbcommon-x11-dev libx11-xcb-dev`.

To try it without hardware keep **Interface = virtual**, switch **Emulator** on and click
**Connect**. On the *Network* tab click **Start**: TPDO1 frames start arriving, and anything sent as
RPDO1 can be read back from SDO `0x2200:01`.

## Interfaces

| Interface | Channel | Notes |
|---|---|---|
| `virtual` | any name | In-process bus, for the emulator |
| `udp_multicast` | `239.74.163.2` | Between processes on one machine or LAN, e.g. with `canopen-emulator` |
| `socketcan` | `can0`, `vcan0` | Linux only; set the bitrate with `ip link` |
| `pcan` | `PCAN_USBBUS1` | Needs the PEAK driver (PCANBasic; PCBUSB on macOS) |
| `slcan` | `COM3`, `/dev/ttyACM0` | CANable, USBtin and other slcan adapters |

## Emulator in a separate process

```bash
canopen-emulator --node 5                                        # udp_multicast
canopen-emulator --interface socketcan --channel vcan0 --node 5  # Linux virtual CAN
```

Then connect the app to the same interface and channel with **Emulator** off.

Emulated object dictionary: 1000, 1001, 1008 (device name, segmented), 1009, 100A, 1017
(heartbeat ms), 1018:1–4 (identity), 1800:1/2/5 (TPDO1 COB-ID, type, event timer), 2000 (U32
counter), 2001 (U16, rw), 2002 (string, rw) and 2200:01 (last RPDO1). TPDO1 carries `2000`
(4 bytes) followed by `2001` (2 bytes).

## Tests

```bash
cargo test
```

Unit tests cover the codecs and drivers; `tests/transceiver.rs` runs SDO, NMT and PDO against the
emulator and every window function through the app's session; `src/ui/tests.rs` has UI tests that
click and type in a headless window. `cargo run --features screenshot` with `CANOPEN_SCREENSHOT=/tmp/shot`
saves a picture of every page.

## Builds

`.github/workflows/build.yml` builds Linux, Windows and macOS (Apple Silicon) executables on one
Linux runner: Windows with `cargo xwin`, macOS with `cargo zigbuild` and the macOS SDK. Only gpui's
16 Direct3D shaders are compiled in a short Windows job, because `fxc.exe` runs nowhere else. The
macOS shader source is committed as `ci/gpui-pre-apple-<version>.metal`; after updating gpui, run
`ci/macos-shaders.sh` on a Mac. Pushing a `v*` tag attaches the builds to a GitHub release.

The macOS app is not notarized. After downloading, run
`xattr -dr com.apple.quarantine "CANopen Transceiver.app"` once. The Linux build needs glibc 2.39
or newer (Ubuntu 24.04, Debian 13, Fedora 40).

With Preferences → Updates on, the app checks the latest GitHub release at startup and offers to
download and install it, then restart. It looks for the archive names above, so keep them when
changing the workflow. It replaces the app (the whole `.app` on macOS) where it is, so that folder
must be writable; `canopen-emulator` is not updated.

## Limits

SDO block transfer (optional in CiA 301), EDS/DCF import and PDO mapping are not implemented; PDO
payloads are raw bytes. Kvaser, Vector, IXXAT, gs_usb and the other python-can backends of the
Python version are not available.
