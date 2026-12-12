# KAT500 Server

A small network server for the **Elecraft KAT500** automatic antenna tuner, for Windows and Linux.
It runs on the computer wired to the KAT500's **PC DATA** serial port and lets programs on the
network control the tuner.

It uses the same `tuner::…` line protocol as Elecraft's KAT500 remote server, so clients such as
**K3_P3 Control** work with it unchanged. Unlike that server, it also acts on **band** and
**frequency** from a client. It sends them to the KAT500 as `BN` and `F` commands, so the tuner
switches band and **recalls its tuning memory at once, with no RF**. A remote station can change
band on the radio and have the KAT500 follow before the first transmission.

## With K3_P3 Control: tighter tuning for remote operation

[K3_P3 Control](https://github.com/ldocull/K3_P3_control) runs the K3 / K3S from anywhere on
the network. When the KAT500 is not wired to the K3 (no AUXBUS band data), the tuner has
nothing to go on but RF. With Elecraft's server, a band change on the radio leaves the KAT500
on the old band's settings until you transmit. The first transmission on the new band then
goes into a mismatch while the tuner counts the frequency and switches.

K3_P3 Control and KAT500 Server close that gap:

1. K3_P3 Control watches VFO A over CAT. On a band change it sends KAT500 Server the band and
   frequency right away. Within a band it sends the frequency once the VFO has been still for
   0.4 s.
2. KAT500 Server sends them straight to the tuner (`BN`, then `F`). The KAT500 switches band
   and recalls its stored L/C settings for that frequency, with **no RF**.
3. K3_P3 Control then selects the antenna and mode from its band table. The WR9R antenna
   switch follows at the same time.

So the tuner is already matched when you key up, as if the KAT500 were cabled to the radio.
The radio, the tuner and the antenna switch can each be on a different computer.

K3_P3 Control also shows what KAT500 Server reports: SWR, tune state, mode, antenna, KAT500
faults (in red), and whether the tuner is answering. Pick the server with the KAT500 **Port**
setting in its Antennas window: 4628 for KAT500 Server, 4627 for Elecraft's server.

## Elecraft's server and this one

- KAT500 Server listens on **TCP port 4628**. Elecraft's server uses 4627, so the two never
  clash on the network.
- Only **one** program can open the KAT500's serial port. Run either KAT500 Server or Elecraft's
  server or KAT500 Utility, not more than one at once. Stop one before starting the other.

## Download

Get the latest release from the **Releases** page:

| File | For |
|---|---|
| `KAT500_Server-windows-x64.zip` | Windows 10/11 (64-bit) |
| `kat500-server_…_amd64.deb` | Debian, Ubuntu, Mint, Raspberry Pi OS 64-bit on x86 |
| `KAT500_Server-linux-x86_64.tar.gz` | Other Linux (glibc 2.35 or later) |

On Windows, open the zip and use **Extract All** before running the program.

## Setup

1. Connect the KAT500's **PC DATA** port to the computer (RS-232, or a USB serial adapter).
2. Find the port name:

   ```
   kat500_server --list-ports
   ```

3. Run `kat500_server` once. It writes `kat500_server.json` and starts: on Windows the file goes
   beside `kat500_server.exe`, on Linux in the current folder. Stop the server (Windows: right-click
   its tray icon and choose **Quit**; Linux: Ctrl+C), then edit the file:

   ```json
   {
     "serial_port": "COM3",
     "baud": 38400,
     "listen": "0.0.0.0:4628",
     "user": "admin",
     "password": "admin",
     "poll_ms": 200
   }
   ```

   | Setting | Meaning |
   |---|---|
   | `serial_port` | `COM3` on Windows, `/dev/ttyUSB0` (or similar) on Linux |
   | `baud` | The KAT500's serial speed: 38400 (its default), 19200, 9600 or 4800 |
   | `listen` | Address and TCP port to serve on. `0.0.0.0` means every network interface |
   | `user`, `password` | The login clients must send. An empty password lets any client in |
   | `poll_ms` | How often SWR and tune state are read, 50 to 2000 ms |

4. Run `kat500_server` again. It logs the KAT500's firmware and serial number once it is talking
   to the tuner.

On Windows the server runs in the notification area (system tray), with no window. Hover over the
WR9R icon to see the KAT500 link, SWR and number of clients. Right-click it to open the log, open the
settings (in Notepad) or quit. The log is `kat500_server.log`, beside the settings file. After you
change the settings, quit the server and start it again. If the server cannot start, for example
because another copy already uses the port, it shows a message box.

Other options:

```
--config <file>   use this settings file
--console         Windows: run in a console window instead of the tray
--verbose         log every command sent to the KAT500 and every reply
--help, --version
```

On Linux, your user must be in the `dialout` group to open the serial port:
`sudo usermod -aG dialout $USER`, then log out and back in.

### Run it at start-up

- **Windows:** press Win+R, enter `shell:startup`, and put a shortcut to `kat500_server.exe` in
  the folder that opens. The server then starts in the tray each time you log on. To run it
  before anyone logs on, use Task Scheduler instead, with a task that runs
  `kat500_server.exe --console` at start-up.
- **Linux:** the release includes `kat500-server.service`. Copy it to `/etc/systemd/system/`,
  set `User=` to a user in the `dialout` group, put the settings in `/etc/kat500_server.json`,
  then run `sudo systemctl enable --now kat500-server`.

## Using it from K3_P3 Control

In the Antennas window, set the KAT500 IP to this computer and **Port** to `4628`, then click
**Save**. The KAT500 section's title changes to "KAT500 Server". Untick **Direct connect** so
the app sends the band and frequency. When the K3 changes band or VFO A settles, the KAT500
recalls its memory for the new frequency.

## Protocol

Lines of text, each ending in a newline: `group::kind::name::value`.

**Client to server**

| Line | Does |
|---|---|
| `server::login::<user>::<password>` | Log in. Must be first when a password is set |
| `tuner::meter::Band::40m` | `BN03;`: switch to the band (160m … 6m) |
| `tuner::meter::Frequency::7074` | `F 7074;`: recall the settings for 7074 kHz, no RF |
| `tuner::dropdown::Antenna::One` / `Two` / `Three` | `AN1;` … `AN3;` |
| `tuner::dropdown::Mode::Auto` / `Manual` / `Bypass` | `MDA;` / `MDM;` / `MDB;` |
| `tuner::button::Tune::1` | `T;`: full tune (needs RF). `Tune::0` cancels it (`CT;`) |
| `tuner::button::ClearFault::1` | `FLTC;`: clear the fault LED |
| `server::raw::<commands>` | Send KAT500 commands as they are, e.g. `server::raw::VSWRB;` |
| `server::status` | Resend every value |

**Server to client**: every value when a client logs in, then each one again when it changes.

| Line | Meaning |
|---|---|
| `server::login::OK` / `Failed` | Login result |
| `server::link::Connected` / `Disconnected` | Whether the KAT500 answers on the serial port |
| `tuner::meter::VSWR::1.23` | SWR |
| `tuner::led::Tune::1` / `0` | Tuning |
| `tuner::dropdown::Mode::…`, `tuner::dropdown::Antenna::…` | Mode and antenna |
| `tuner::meter::Band::40m`, `tuner::meter::Frequency::7074` | The KAT500's band and frequency (kHz) |
| `tuner::led::Fault::1` / `0`, `tuner::meter::Fault::<text>` | Fault state |
| `server::raw::<reply>;` | Replies to a `server::raw` command, sent only to that client |

You can try it with any line-based TCP tool, for example `ncat <host> 4628`. Then type
`server::login::admin::admin` and `tuner::meter::Band::20m`.

## KAT500 commands used

From Elecraft's *KAT500 Serial Command Reference* (firmware 02.12): `BN`, `F`, `AN`, `MD`, `T`,
`CT`, `FLTC`, and for polling `VSWR`, `TP`, `MD`, `AN`, `BN`, `F`, `FLT`, `RV`, `SN`. At start-up
the server sends `;` until the KAT500 answers, which wakes it if it is asleep. If the tuner stops
answering for 3 seconds, the server wakes it again. If the serial port goes away (USB unplugged),
it reopens it every 3 seconds.

The KAT500 ignores `F` while it is tuning, and ignores relay changes while transmitting above its
amp key interrupt power (`AKIP`).

## Building

```
cargo build --release
```

The program is `target/release/kat500_server` (`.exe` on Windows). It needs no extra system
libraries on Linux.

## License

GPL-3.0-or-later. See [LICENSE](LICENSE).
