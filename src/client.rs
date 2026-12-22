//! Blocking TCP client for the OpenRGB SDK server.
//!
//! The server lives at `127.0.0.1` (port 6742 by default) and speaks the
//! protocol implemented in [`crate::protocol`]. One client instance wraps one
//! TCP connection; the usual session is: `handshake` -> `settle_count` ->
//! `enumerate` -> send packets -> drop.

use std::fmt;
use std::io::{ErrorKind, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, TcpStream};
use std::time::{Duration, Instant};

use crate::protocol::{self, Controller};

/// Default OpenRGB SDK port; 6742 spells "ORGB" on a phone keypad.
/// Configurable because OpenRGB itself lets users change it.
pub const DEFAULT_PORT: u16 = 6742;

/// How long we wait for the server to answer any single request.
const READ_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug)]
pub enum SdkError {
    /// The server did not answer within the read timeout.
    Timeout,
    Io(std::io::Error),
    /// The server answered with something we could not make sense of.
    Protocol(String),
}

impl fmt::Display for SdkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SdkError::Timeout => write!(f, "timed out waiting for the OpenRGB SDK server"),
            SdkError::Io(e) => write!(f, "connection error: {e}"),
            SdkError::Protocol(msg) => write!(f, "protocol error: {msg}"),
        }
    }
}

/// Loopback address for the OpenRGB SDK server on `port`.
pub fn server_addr(port: u16) -> SocketAddr {
    SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, port))
}

pub struct Client {
    stream: TcpStream,
}

impl Client {
    pub fn new(stream: TcpStream) -> Self {
        let _ = stream.set_nodelay(true);
        let _ = stream.set_read_timeout(Some(READ_TIMEOUT));
        Client { stream }
    }

    /// Introduce ourselves and agree on a protocol version. Returns the
    /// negotiated version; `0` means a pre-versioning server (OpenRGB 0.3).
    pub fn handshake(&mut self) -> Result<u32, SdkError> {
        self.write(&protocol::set_client_name("norgb"))?;
        // Ask twice before assuming an ancient protocol-0 server: a busy
        // login-time server can simply be slow to answer the first probe.
        for _ in 0..2 {
            self.write(&protocol::request_protocol_version(protocol::MAX_PROTOCOL))?;
            match self.read_packet(protocol::pkt::PROTOCOL_VERSION, 0) {
                Ok(data) if data.len() == 4 => {
                    let server_version = u32::from_le_bytes([data[0], data[1], data[2], data[3]]);
                    return Ok(server_version.min(protocol::MAX_PROTOCOL));
                }
                Ok(data) => {
                    return Err(SdkError::Protocol(format!(
                        "malformed protocol version response ({} bytes)",
                        data.len()
                    )))
                }
                Err(SdkError::Timeout) => continue,
                Err(e) => return Err(e),
            }
        }
        // No answer at all: OpenRGB 0.3-era servers predate versioning.
        Ok(0)
    }

    /// Send a cheap request and consume its reply. Because the server handles
    /// requests in order, a completed reply proves that everything sent
    /// earlier on this connection has been fully processed.
    pub fn round_trip_count(&mut self) -> Result<u32, SdkError> {
        self.write(&protocol::request_controller_count())?;
        let data = self.read_packet(protocol::pkt::CONTROLLER_COUNT, 0)?;
        let data: [u8; 4] = data
            .try_into()
            .map_err(|_| SdkError::Protocol("malformed controller count response".into()))?;
        Ok(u32::from_le_bytes(data))
    }

    /// Enumerate every RGB controller the server knows about.
    pub fn enumerate(&mut self, proto: u32) -> Result<Vec<Controller>, SdkError> {
        let count = self.round_trip_count()?;

        let mut controllers = Vec::new();
        for index in 0..count {
            self.write(&protocol::request_controller_data(index, proto))?;
            let data = self.read_packet(protocol::pkt::CONTROLLER_DATA, index)?;
            let controller =
                protocol::parse_device(&data, proto, index).map_err(SdkError::Protocol)?;
            controllers.push(controller);
        }
        Ok(controllers)
    }

    pub fn write(&mut self, packet: &[u8]) -> Result<(), SdkError> {
        self.stream.write_all(packet).map_err(SdkError::Io)
    }

    /// Read the next packet, skipping anything the server pushes that we did
    /// not ask for (device list updates, detection notices, ...).
    fn read_packet(&mut self, want_id: u32, want_dev: u32) -> Result<Vec<u8>, SdkError> {
        loop {
            let mut header = [0u8; 16];
            self.stream
                .read_exact(&mut header)
                .map_err(|e| map_io_error(e, "reading packet header"))?;
            if header[0..4] != *protocol::MAGIC {
                return Err(SdkError::Protocol(
                    "stream lost sync: packet magic mismatch".into(),
                ));
            }
            let dev = u32::from_le_bytes(header[4..8].try_into().unwrap());
            let id = u32::from_le_bytes(header[8..12].try_into().unwrap());
            let size = u32::from_le_bytes(header[12..16].try_into().unwrap()) as usize;
            if size > protocol::MAX_PACKET_SIZE {
                return Err(SdkError::Protocol(format!(
                    "server sent a {size} byte packet, exceeding the sanity limit"
                )));
            }
            let mut data = vec![0u8; size];
            self.stream
                .read_exact(&mut data)
                .map_err(|e| map_io_error(e, "reading packet payload"))?;
            if id == want_id && dev == want_dev {
                return Ok(data);
            }
        }
    }
}

/// Poll the controller count until it stops changing.
///
/// OpenRGB opens its SDK server *before* background hardware detection
/// finishes, so right after connecting the list can still grow — which is
/// exactly the situation when norgb runs at login. Acting on the first count
/// would darken only the devices detected so far.
pub fn settle_count(client: &mut Client, max_wait: Duration) -> Result<u32, SdkError> {
    let start = Instant::now();
    let mut last: Option<u32> = None;
    let mut stable_polls: u32 = 0;
    loop {
        let count = client.round_trip_count()?;
        stable_polls = if last == Some(count) {
            stable_polls + 1
        } else {
            1
        };
        last = Some(count);
        // Two consecutive identical non-zero polls are good enough; late
        // arrivals are caught by the post-action re-check. A zero count keeps
        // polling: detection may simply not have reported anything yet.
        if (stable_polls >= 2 && count > 0) || start.elapsed() >= max_wait {
            return Ok(count);
        }
        std::thread::sleep(Duration::from_millis(1000));
    }
}

fn map_io_error(e: std::io::Error, context: &str) -> SdkError {
    match e.kind() {
        ErrorKind::WouldBlock | ErrorKind::TimedOut => SdkError::Timeout,
        _ => SdkError::Io(std::io::Error::new(e.kind(), format!("{context}: {e}"))),
    }
}
