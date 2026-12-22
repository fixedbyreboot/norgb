//! norgb — makes every RGB device OpenRGB can see go dark, once, then exits.
//!
//! No service, no tray icon, no background process. Designed to be registered
//! once with `--install` so it runs at every login.
//!
//! Module map:
//! - `protocol`: OpenRGB SDK wire format, device parsing, blackout planning
//! - `client`: blocking TCP client for the OpenRGB SDK server
//! - `win`: hand-rolled Win32 (console attach, registry reads, message boxes)
//! - `log`: file + console logging

#![windows_subsystem = "windows"]

mod client;
mod log;
mod protocol;
mod win;

use std::io::Write as _;
use std::net::TcpStream;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use protocol::Controller;

/// Registry value that runs norgb at login.
const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_VALUE_NAME: &str = "norgb";
/// Where norgb remembers its configuration.
const APP_KEY: &str = r"HKCU\Software\norgb";
const APP_SUBKEY: &str = r"Software\norgb";
const OPENRGB_PATH_VALUE: &str = "OpenRGBPath";
const OPENRGB_PORT_VALUE: &str = "OpenRGBPort";
/// Launch child processes without inheriting/creating a console window.
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

const HELP: &str = "\
norgb {version}

Makes every RGB device OpenRGB can see go dark, once, then exits.
No tray icon, no service, no background anything.

USAGE
    norgb [COMMAND] [OPTIONS]

COMMANDS
    run            Turn every device off (the default; what runs at login)
    --list         Show every device OpenRGB can see and what would happen
    --install      Run norgb automatically at every login (HKCU Run key,
                   no admin required; undo with --uninstall)
    --uninstall    Remove the login registration
    --status       Show whether norgb is registered and where OpenRGB is

OPTIONS
    --openrgb <PATH>   Path to OpenRGB.exe (default: auto-detected)
    --port <NUMBER>    OpenRGB SDK server port (default: 6742)
    -v, --verbose      More detail on the console and in the log
    -V, --version      Print the version
    -h, --help         This text

ENVIRONMENT
    NORGB_NO_DIALOG=1  Never show message boxes; scripts can set this so
                       interactive commands never block waiting for a click

HOW IT WORKS
    norgb briefly launches OpenRGB's SDK server (\"OpenRGB.exe --server\"),
    tells it to switch every controller to its off mode (or paints every LED
    black when there is no off mode), then closes OpenRGB again. The whole
    thing takes a few seconds and nothing keeps running afterwards.

    RGB comes back after a shutdown because the GPU firmware re-initialises
    its LEDs on every power cycle; norgb simply re-darkens them at login.
    Some systems also relight RGB when waking from sleep or hibernation;
    norgb currently re-darkens only at login.
";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Invocation {
    Run,
    List,
    Install,
    Uninstall,
    Status,
    Help,
    Version,
}

struct Options {
    command: Invocation,
    verbose: bool,
    openrgb: Option<PathBuf>,
    port: Option<u16>,
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let opts = match parse_args(&args) {
        Ok(opts) => opts,
        Err(err) => {
            bare_error(&err);
            std::process::exit(2);
        }
    };

    // Interactive commands (and verbose runs) talk to the terminal they were
    // started from; a plain `run` — the login case — stays completely silent.
    let interactive = opts.verbose || !matches!(opts.command, Invocation::Run);
    let _attached = log::init(opts.verbose, interactive);

    let code = match opts.command {
        Invocation::Help => {
            show(&HELP.replace("{version}", env!("CARGO_PKG_VERSION")));
            0
        }
        Invocation::Version => {
            show(&format!("norgb {}", env!("CARGO_PKG_VERSION")));
            0
        }
        Invocation::Run => cmd_run(opts.openrgb.as_deref(), opts.port),
        Invocation::List => cmd_list(opts.openrgb.as_deref(), opts.port),
        Invocation::Install => cmd_install(opts.openrgb.as_deref(), opts.port),
        Invocation::Uninstall => cmd_uninstall(),
        Invocation::Status => cmd_status(opts.openrgb.as_deref(), opts.port),
    };
    std::process::exit(code);
}

// ---------------------------------------------------------------------------
// Argument parsing
// ---------------------------------------------------------------------------

fn parse_args(args: &[String]) -> Result<Options, String> {
    let mut opts = Options {
        command: Invocation::Run,
        verbose: false,
        openrgb: None,
        port: None,
    };
    let mut command_flag: Option<&str> = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "run" | "--run" | "--list" | "--install" | "--uninstall" | "--status" | "-V"
            | "--version" => {
                let flag = args[i].as_str();
                if let Some(first) = command_flag {
                    return Err(format!(
                        "pass only one command (got both \"{first}\" and \"{flag}\")"
                    ));
                }
                command_flag = Some(flag);
                opts.command = match flag {
                    "--list" => Invocation::List,
                    "--install" => Invocation::Install,
                    "--uninstall" => Invocation::Uninstall,
                    "--status" => Invocation::Status,
                    "-V" | "--version" => Invocation::Version,
                    _ => Invocation::Run,
                };
            }
            "--openrgb" => {
                i += 1;
                match args.get(i) {
                    Some(value) if !value.starts_with('-') => {
                        opts.openrgb = Some(PathBuf::from(value));
                    }
                    Some(value) => {
                        return Err(format!(
                            "--openrgb needs a path argument, got flag \"{value}\" (see --help)"
                        ));
                    }
                    None => return Err("--openrgb needs a path argument (see --help)".into()),
                }
            }
            "--port" => {
                i += 1;
                let Some(value) = args.get(i) else {
                    return Err("--port needs a port number (see --help)".into());
                };
                match value.parse::<u16>() {
                    Ok(port) if port > 0 => opts.port = Some(port),
                    _ => {
                        return Err(format!(
                            "--port needs a number between 1 and 65535, got \"{value}\""
                        ));
                    }
                }
            }
            "-v" | "--verbose" => opts.verbose = true,
            other => return Err(format!("unknown argument \"{other}\" (see --help)")),
        }
        i += 1;
    }

    // Help always wins, regardless of position or other commands.
    if args.iter().any(|a| a == "-h" || a == "--help") {
        opts.command = Invocation::Help;
    }
    Ok(opts)
}

// ---------------------------------------------------------------------------
// Commands
// ---------------------------------------------------------------------------

fn cmd_run(openrgb: Option<&Path>, port: Option<u16>) -> i32 {
    let Some(path) = resolve_openrgb(openrgb) else {
        log::error(
            "OpenRGB.exe not found — install OpenRGB, or point me at it with --openrgb <path>",
        );
        return 1;
    };
    let port = resolve_port(port);
    log::debug(&format!(
        "using OpenRGB: {} (SDK port {port})",
        path.display()
    ));

    let result = with_session(&path, port, &mut |client, proto, controllers| {
        let mut devices = 0usize;
        // (controller index, mode index) for every mode-based blackout, so we
        // can verify afterwards that the server really switched modes.
        let mut applied_modes: Vec<(u32, usize)> = Vec::new();

        for c in controllers {
            let plan = protocol::plan(c);
            log::info(&format!("{}: {}", c.name, plan.describe(c)));
            for packet in plan.packets(c, proto) {
                client
                    .write(&packet)
                    .map_err(|err| format!("failed to talk to \"{}\": {err}", c.name))?;
            }
            if let protocol::Strategy::OffMode(mode_idx)
            | protocol::Strategy::DirectBlack(mode_idx)
            | protocol::Strategy::StaticBlack(mode_idx) = &plan
            {
                applied_modes.push((c.index, *mode_idx));
            }
            devices += 1;
        }

        // Verify the writes landed: read every controller back and confirm
        // the ones we switched are now reporting the target mode as active.
        if !applied_modes.is_empty() {
            let fresh = client
                .enumerate(proto)
                .map_err(|err| format!("verification read failed: {err}"))?;
            for (controller_idx, expected_mode) in &applied_modes {
                match fresh.iter().find(|c| c.index == *controller_idx) {
                    Some(c) => {
                        if c.active_mode != *expected_mode as i32 {
                            return Err(format!(
                                "\"{}\" did not switch to its off mode (active mode is still #{})",
                                c.name, c.active_mode
                            ));
                        }
                        log::debug(&format!(
                            "verified: \"{}\" is now in mode #{}",
                            c.name, c.active_mode
                        ));
                    }
                    None => log::warn(&format!(
                        "controller #{controller_idx} vanished before verification"
                    )),
                }
            }
        }
        Ok(devices)
    });

    match result {
        Ok(0) => {
            log::info("OpenRGB reports no RGB controllers; nothing to do");
            0
        }
        Ok(devices) => {
            log::info(&format!("blackout complete - {devices} device(s) dark"));
            0
        }
        Err(err) => {
            log::error(&format!("blackout failed: {err}"));
            1
        }
    }
}

fn cmd_list(openrgb: Option<&Path>, port: Option<u16>) -> i32 {
    let Some(path) = resolve_openrgb(openrgb) else {
        notify_error("OpenRGB.exe not found.\n\nInstall OpenRGB, or point norgb at it with:\n    norgb --openrgb \"C:\\path\\to\\OpenRGB.exe\" --list");
        return 1;
    };
    let port = resolve_port(port);

    let mut rows: Vec<String> = Vec::new();
    let result = with_session(&path, port, &mut |_client, _proto, controllers| {
        rows.clear();
        for c in controllers {
            log::debug(&format!(
                "controller {} \"{}\" at {} (active mode {})",
                c.index, c.name, c.location, c.active_mode
            ));
        }
        rows.push(format!(
            "{:<4}  {:<30}  {:<16}  {:>5}  {}",
            "idx", "device", "vendor", "leds", "action"
        ));
        for c in controllers {
            let plan = protocol::plan(c);
            rows.push(format!(
                "{:<4}  {:<30}  {:<16}  {:>5}  {}",
                c.index,
                truncate(&c.name, 30),
                truncate(&c.vendor, 16),
                c.num_leds,
                plan.describe(c)
            ));
        }
        Ok(())
    });

    match result {
        Ok(()) => {
            if rows.len() <= 1 {
                notify("OpenRGB reports no RGB controllers.");
            } else {
                notify(&rows.join("\n"));
            }
            0
        }
        Err(err) => {
            notify_error(&format!("listing failed: {err}"));
            1
        }
    }
}

fn cmd_install(openrgb: Option<&Path>, port: Option<u16>) -> i32 {
    let Ok(self_exe) = std::env::current_exe() else {
        notify_error("could not determine norgb's own path");
        return 1;
    };

    let Some(openrgb_path) = resolve_openrgb(openrgb) else {
        notify_error(
            "OpenRGB.exe not found.\n\nInstall OpenRGB first, or register with an explicit path:\n    norgb --openrgb \"C:\\path\\to\\OpenRGB.exe\" --install",
        );
        return 1;
    };
    let sdk_port = resolve_port(port);

    // Launch ourselves with `run` at every login.
    let run_data = format!("\"{}\" run", self_exe.display());
    if let Err(err) = reg(&[
        "add",
        RUN_KEY,
        "/v",
        RUN_VALUE_NAME,
        "/t",
        "REG_SZ",
        "/d",
        &run_data,
        "/f",
    ]) {
        notify_error(&format!("could not write the login registration: {err}"));
        return 1;
    }
    if let Err(err) = reg(&[
        "add",
        APP_KEY,
        "/v",
        OPENRGB_PATH_VALUE,
        "/t",
        "REG_SZ",
        "/d",
        &openrgb_path.display().to_string(),
        "/f",
    ]) {
        notify_error(&format!("could not remember the OpenRGB path: {err}"));
        return 1;
    }
    let port_str = sdk_port.to_string();
    if let Err(err) = reg(&[
        "add",
        APP_KEY,
        "/v",
        OPENRGB_PORT_VALUE,
        "/t",
        "REG_SZ",
        "/d",
        &port_str,
        "/f",
    ]) {
        notify_error(&format!("could not remember the SDK port: {err}"));
        return 1;
    }

    notify(&format!(
        "norgb is registered to run at login.\n\n  norgb:    {}\n  OpenRGB:  {}\n  SDK port: {}\n  log:      {}\n\nUndo any time with: norgb --uninstall",
        self_exe.display(),
        openrgb_path.display(),
        sdk_port,
        log_file_display()
    ));
    0
}

fn cmd_uninstall() -> i32 {
    let mut removed = false;

    // Probe before deleting so localized "not found" error text never has to
    // be parsed.
    if win::query_hkcu_string(RUN_SUBKEY, RUN_VALUE_NAME).is_some() {
        if let Err(err) = reg(&["delete", RUN_KEY, "/v", RUN_VALUE_NAME, "/f"]) {
            notify_error(&format!("could not remove the login registration: {err}"));
            return 1;
        }
        removed = true;
    }
    if win::query_hkcu_string(APP_SUBKEY, OPENRGB_PATH_VALUE).is_some()
        || win::query_hkcu_string(APP_SUBKEY, OPENRGB_PORT_VALUE).is_some()
    {
        let _ = reg(&["delete", APP_KEY, "/f"]);
    }

    if removed {
        notify("norgb will no longer run at login.");
    } else {
        notify("norgb was not registered; nothing to remove.");
    }
    0
}

fn cmd_status(openrgb: Option<&Path>, port: Option<u16>) -> i32 {
    let registered = win::query_hkcu_string(RUN_SUBKEY, RUN_VALUE_NAME).is_some();
    let openrgb_state = match resolve_openrgb(openrgb) {
        Some(p) => p.display().to_string(),
        None => "not found".to_string(),
    };
    show(&format!(
        "registered:  {}\nopenrgb:     {}\nsdk port:    {}\nlog:         {}",
        if registered {
            "yes — runs at every login"
        } else {
            "no — run norgb --install to register"
        },
        openrgb_state,
        resolve_port(port),
        log_file_display(),
    ));
    0
}

// ---------------------------------------------------------------------------
// OpenRGB session management
// ---------------------------------------------------------------------------

/// Work performed against an enumerated SDK session.
type SessionWork<'a, T> =
    &'a mut dyn FnMut(&mut client::Client, u32, &[Controller]) -> Result<T, String>;

/// Run `work` against an OpenRGB SDK server, retrying until it succeeds or the
/// overall deadline passes. Hardware detection right after boot can be slow,
/// which is exactly when norgb runs, hence the patience.
fn with_session<T>(openrgb: &Path, port: u16, work: SessionWork<'_, T>) -> Result<T, String> {
    let deadline = Instant::now() + Duration::from_secs(30);
    let addr = client::server_addr(port);
    loop {
        match single_attempt(openrgb, addr, deadline, work) {
            Ok(value) => return Ok(value),
            Err(err) => {
                log::warn(&format!("attempt failed: {err}"));
                if Instant::now() >= deadline {
                    return Err(err);
                }
                std::thread::sleep(Duration::from_millis(800));
            }
        }
    }
}

/// One connect + enumerate + act cycle. If norgb launched a temporary
/// OpenRGB instance for this attempt, it is always closed again afterwards —
/// the LED state lives in the hardware, not in the process.
fn single_attempt<T>(
    openrgb: &Path,
    addr: std::net::SocketAddr,
    deadline: Instant,
    work: SessionWork<'_, T>,
) -> Result<T, String> {
    let mut spawned: Option<std::process::Child> = None;

    let result: Result<T, String> = 'attempt: {
        let stream = match TcpStream::connect_timeout(&addr, Duration::from_millis(1500)) {
            Ok(existing) => {
                log::debug("connected to an already-running OpenRGB SDK server");
                existing
            }
            Err(_) => {
                let child = match spawn_openrgb(openrgb, addr.port()) {
                    Ok(child) => child,
                    Err(err) => break 'attempt Err(err),
                };
                spawned = Some(child);
                // Wait for the SDK port, but never past the session deadline.
                let give_up_at = deadline.min(Instant::now() + Duration::from_secs(20));
                let started = Instant::now();
                loop {
                    match TcpStream::connect_timeout(&addr, Duration::from_millis(800)) {
                        Ok(stream) => {
                            log::debug(&format!(
                                "temporary OpenRGB instance ready in {:.1}s",
                                started.elapsed().as_secs_f32()
                            ));
                            break stream;
                        }
                        Err(_) => {
                            if Instant::now() >= give_up_at {
                                break 'attempt Err("the temporary OpenRGB instance never opened its SDK server (is a custom SDK port configured? try --port)".into());
                            }
                            if let Some(child) = spawned.as_mut() {
                                if child.try_wait().map(|code| code.is_some()).unwrap_or(false) {
                                    break 'attempt Err("the temporary OpenRGB instance exited on its own (is another OpenRGB instance running without an SDK server?)".into());
                                }
                            }
                            std::thread::sleep(Duration::from_millis(400));
                        }
                    }
                }
            }
        };

        let mut cl = client::Client::new(stream);
        let proto = match cl.handshake() {
            Ok(proto) => proto,
            Err(err) => break 'attempt Err(format!("SDK handshake failed: {err}")),
        };
        log::debug(&format!("negotiated OpenRGB SDK protocol v{proto}"));

        // OpenRGB listens before device detection finishes, so wait for the
        // controller count to settle before trusting it.
        let count = match client::settle_count(&mut cl, Duration::from_secs(10)) {
            Ok(count) => count,
            Err(err) => break 'attempt Err(format!("waiting for device detection failed: {err}")),
        };
        log::debug(&format!(
            "device detection settled at {count} controller(s)"
        ));

        let controllers = match cl.enumerate(proto) {
            Ok(controllers) => controllers,
            Err(err) => break 'attempt Err(format!("device enumeration failed: {err}")),
        };

        let mut value = work(&mut cl, proto, &controllers)?;

        // Late arrivals: if the device list grew (or shrank) while we were
        // working, re-run over the fresh list — the operations are idempotent.
        // The completed round-trip below also guarantees the server processed
        // every packet we sent before we close the socket.
        for _ in 0..2 {
            let count_now = cl
                .round_trip_count()
                .map_err(|err| format!("post-action read failed: {err}"))?;
            if count_now == controllers.len() as u32 {
                break;
            }
            log::warn(&format!(
                "device list changed (now {count_now} controller(s)); re-running"
            ));
            let fresh = cl
                .enumerate(proto)
                .map_err(|err| format!("re-enumeration failed: {err}"))?;
            value = work(&mut cl, proto, &fresh)?;
        }
        Ok(value)
    };

    // Close our own temporary instance; never touch one the user started.
    if spawned.is_some() {
        // Give the server a beat to flush pending writes before it dies.
        std::thread::sleep(Duration::from_millis(400));
        if let Some(mut child) = spawned.take() {
            let _ = child.kill();
            let _ = child.wait();
            log::debug("temporary OpenRGB instance closed");
        }
        // If the port is still open afterwards, an OpenRGB we did not spawn is
        // serving it (for example a shim-launched copy that survived its
        // parent). Harmless, but worth saying in the log.
        if TcpStream::connect_timeout(&addr, Duration::from_millis(500)).is_ok() {
            log::warn(&format!(
                "an OpenRGB SDK server is still listening on port {}; it was not started by norgb",
                addr.port()
            ));
        }
    }

    result
}

fn spawn_openrgb(openrgb: &Path, port: u16) -> Result<std::process::Child, String> {
    log::debug("no SDK server running; launching a temporary OpenRGB instance");
    Command::new(openrgb)
        .arg("--server")
        .arg("--server-port")
        .arg(port.to_string())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|err| format!("failed to launch OpenRGB ({}): {err}", openrgb.display()))
}

// ---------------------------------------------------------------------------
// OpenRGB path / port resolution
// ---------------------------------------------------------------------------

/// Turn a possibly relative path into an absolute one. Login-time runs have
/// `C:\Windows\system32` as their working directory, so a relative path
/// remembered at install time would silently break.
fn absolutize(p: &Path) -> PathBuf {
    if p.is_absolute() {
        return p.to_path_buf();
    }
    std::env::current_dir()
        .map(|cwd| cwd.join(p))
        .unwrap_or_else(|_| p.to_path_buf())
}

/// Resolve the OpenRGB.exe path: explicit argument, remembered path, standard
/// install locations, then PATH.
fn resolve_openrgb(explicit: Option<&Path>) -> Option<PathBuf> {
    if let Some(p) = explicit {
        let absolute = absolutize(p);
        if absolute.is_file() {
            return Some(absolute);
        }
        log::error(&format!("OpenRGB not found at {}", absolute.display()));
        return None;
    }

    if let Some(saved) = win::query_hkcu_string(APP_SUBKEY, OPENRGB_PATH_VALUE) {
        let p = PathBuf::from(saved);
        if p.is_file() {
            return Some(p);
        }
    }

    let mut candidates: Vec<PathBuf> = Vec::new();
    for var in ["ProgramFiles", "ProgramFiles(x86)"] {
        if let Some(dir) = std::env::var_os(var) {
            candidates.push(PathBuf::from(dir).join(r"OpenRGB\OpenRGB.exe"));
        }
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        candidates.push(PathBuf::from(local).join(r"Programs\OpenRGB\OpenRGB.exe"));
    }
    for c in candidates {
        if c.is_file() {
            return Some(c);
        }
    }

    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join("OpenRGB.exe");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }

    None
}

/// Resolve the OpenRGB SDK server port: explicit argument, remembered value,
/// then the well-known default.
fn resolve_port(explicit: Option<u16>) -> u16 {
    if let Some(p) = explicit {
        return p;
    }
    if let Some(saved) = win::query_hkcu_string(APP_SUBKEY, OPENRGB_PORT_VALUE) {
        if let Ok(p) = saved.trim().parse::<u16>() {
            if p > 0 {
                return p;
            }
        }
    }
    client::DEFAULT_PORT
}

// ---------------------------------------------------------------------------
// Registry writes (HKCU only, via reg.exe — no admin rights needed)
// ---------------------------------------------------------------------------

/// Absolute path to reg.exe so a planted look-alike on PATH can never win.
fn reg_exe() -> PathBuf {
    std::env::var_os("SystemRoot")
        .map(|root| PathBuf::from(root).join(r"System32\reg.exe"))
        .unwrap_or_else(|| PathBuf::from("reg"))
}

fn reg(args: &[&str]) -> Result<String, String> {
    let out = Command::new(reg_exe())
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|err| format!("failed to run reg.exe: {err}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

// ---------------------------------------------------------------------------
// Small utilities
// ---------------------------------------------------------------------------

/// Scripts and scheduled tasks cannot click message boxes; setting this
/// environment variable makes interactive output fall back to the log file.
fn dialogs_enabled() -> bool {
    std::env::var_os("NORGB_NO_DIALOG").is_none()
}

/// Print to the console if one is attached, otherwise show a dialog.
fn notify(text: &str) {
    if log::console_attached() {
        let _ = writeln!(std::io::stdout(), "{text}");
    } else if dialogs_enabled() {
        win::message_box_info(text);
    } else {
        // Nowhere interactive to show it; keep it in the log file instead.
        log::warn(&format!(
            "message suppressed (no console, dialogs disabled): {text}"
        ));
    }
}

fn notify_error(text: &str) {
    if log::console_attached() {
        let _ = writeln!(std::io::stdout(), "{text}");
    } else if dialogs_enabled() {
        win::message_box_error(text);
    } else {
        log::error(&format!(
            "error suppressed (no console, dialogs disabled): {text}"
        ));
    }
}

/// Same as [`notify`], used for --help/--status/--version output.
fn show(text: &str) {
    notify(text);
}

/// Used before logging is initialised (argument parse errors).
fn bare_error(text: &str) {
    if win::attach_parent_console() {
        let _ = writeln!(std::io::stdout(), "norgb: {text}");
        let _ = std::io::stdout().flush();
    } else if dialogs_enabled() {
        win::message_box_error(text);
    }
}

fn truncate(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_string()
    } else {
        let cut: String = s.chars().take(max_chars - 1).collect();
        format!("{cut}~")
    }
}

fn log_file_display() -> String {
    let Some(local) = std::env::var_os("LOCALAPPDATA") else {
        return "unavailable".to_string();
    };
    let path = PathBuf::from(local)
        .join(r"norgb\norgb.log")
        .display()
        .to_string();
    if log::file_available() {
        path
    } else {
        format!("{path} (unavailable this run)")
    }
}
