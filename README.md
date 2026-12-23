# norgb

[![CI](https://github.com/fixedbyreboot/norgb/actions/workflows/ci.yml/badge.svg)](https://github.com/fixedbyreboot/norgb/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
![Platform](https://img.shields.io/badge/platform-Windows-blue)

Makes every RGB device OpenRGB can see go dark, once, then exits.

No service. No tray icon. No background process. One small binary, zero
dependencies, run once and forgotten.

```text
login ──► norgb run
             │
             ├─ an OpenRGB SDK server is already running? ──► use it as-is
             │
             └─ launch `OpenRGB.exe --server` (headless, invisible)
                    │
                    ├─ switch every controller to its off mode
                    │    (or paint every LED black when there is none)
                    ├─ read every device back to verify it took effect
                    └─ close the temporary OpenRGB instance
                          │
                          └─ nothing left running
```

## Why

GPU (and motherboard) RGB firmware re-initialises its LEDs on every power
cycle, so a dark setup turns back into a rainbow every time the PC shuts
down. OpenRGB can fix this, but its autostart keeps a full application — or a
service — running around the clock for a job that takes five seconds.

norgb is that five seconds: at login it briefly launches OpenRGB's SDK
server, turns everything off, and closes it again. The LED state lives in the
hardware, so nothing needs to keep running afterwards.

## Requirements

- Windows 10 or 11 (Linux: not planned, see [below](#linux))
- [OpenRGB](https://openrgb.org/) 1.x installed (norgb drives it; it does
  not replace it)

## Linux

Not planned. Linux doesn't need a dedicated tool for this; running something
at login just depends on which init system you're on:

**systemd:**

```sh
# /etc/systemd/system/rgb-off.service
[Unit]
Description=Turn off all RGB devices via OpenRGB
After=multi-user.target

[Service]
Type=oneshot
ExecStart=/usr/bin/openrgb -m off
RemainAfterExit=yes

[Install]
WantedBy=multi-user.target
```

```sh
sudo systemctl enable --now rgb-off.service
```

**OpenRC, runit, and other init systems:** run the same one-liner,
`openrgb -m off`, from your login script, window manager autostart file,
or a service file written for your init system. That's the whole trick:
apply it once at login and let it go.

See [Turning off RGB automatically on Linux](https://www.marginalia.nu/misc/turn-off-rgb/)
for a write-up of this approach.

## Usage

| Command | What it does |
| --- | --- |
| `norgb` or `norgb run` | Turn every device off, then exit |
| `norgb --list` | Show every device OpenRGB can see and what would happen |
| `norgb --install` | Run norgb automatically at every login |
| `norgb --uninstall` | Remove the login registration |
| `norgb --status` | Show registration state and detected OpenRGB path |
| `norgb --openrgb <PATH>` | Use a specific OpenRGB.exe |
| `norgb --port <NUMBER>` | Use a specific OpenRGB SDK server port (default 6742) |
| `norgb -v` | Verbose output |

`--install` writes one value under `HKCU\...\CurrentVersion\Run` — no admin
rights, visible in Task Manager's Startup apps, removable with `--uninstall`.

If you changed the SDK server port inside OpenRGB's own settings, pass
`--port <NUMBER>` to `--install` (norgb remembers it) — otherwise the
temporary OpenRGB instance norgb launches will listen on the port you chose,
while norgb would be looking in the wrong place.

Runs at login are completely silent and invisible. If anything goes wrong it
is logged to `%LOCALAPPDATA%\norgb\norgb.log` and norgb quietly retries for
up to about 30 seconds (hardware detection can be slow right after boot —
norgb waits for the device list to settle before acting, and re-checks it
afterwards so devices that appeared late are still darkened).

## How devices are turned off

Per device, in order of preference:

1. a mode named **Off** — apply it (hardware-side off, the cleanest option)
2. a mode named **Direct** — apply it, then paint every LED black
3. a mode named **Static** — apply it with a black color
4. otherwise paint every LED black in the current mode

norgb never writes modes to device memory (`SaveMode` is never sent), so it
is non-destructive: nothing is persisted to EEPROMs, the change simply lives
in the hardware until the next power cycle — which is exactly the point.

## Building

```sh
cargo build --release
```

The binary lands in `target/release/norgb.exe` (~290 KB, no DLLs, no
runtime dependencies beyond Windows itself). Prebuilt binaries are attached
to [GitHub Releases](../../releases) by CI.

```sh
cargo test      # protocol and utility unit tests
cargo clippy    # lint
```

## Notes

- Already comfortable with a startup shortcut? Putting
  `OpenRGB.exe --mode off` into `shell:startup` also gets you a dark setup
  (OpenRGB applies the mode and exits by itself). norgb adds per-device
  fallbacks for hardware without an off mode, retries when login-time
  detection is slow, verification that every device actually went dark, and
  a log file for when it didn't. OpenRGB's CLI also exits with code 0 even
  when the requested mode doesn't exist, so there is no way to tell.
- norgb only ever terminates an OpenRGB instance **it launched itself**. If
  you are running OpenRGB yourself, it connects to your instance, does its
  job, and leaves it alone.
- RGB can come back when the machine wakes from sleep or hibernation; norgb
  currently re-darkens only at login. If your hardware does this, a
  Task Scheduler trigger on resume running `norgb run` is a workable
  companion (or poke the maintainer — it could be an `--install` option).
- Scripting note: interactive commands (`--list`, `--install`, ...) show a
  message box when there is no console. Set `NORGB_NO_DIALOG=1` to get plain
  output/log-only behavior instead, so automation can never block on a dialog.
- If RGB RAM or some onboard controllers don't show up, that is OpenRGB's
  driver situation (PawnIO/admin rights on Windows), not norgb's — the same
  devices are missing in OpenRGB itself.
- Device access is norgb relaying OpenRGB's own work over its documented
  [SDK protocol](https://github.com/CalcProgrammer1/OpenRGB/blob/master/Documentation/OpenRGBSDK.md)
  (negotiating protocol version 3). All credit for the hard part — the device
  support — belongs to the OpenRGB project.

## License

[MIT](LICENSE)
