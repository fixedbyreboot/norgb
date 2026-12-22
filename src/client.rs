//! Blocking TCP client for the OpenRGB SDK server.
//!
//! The server lives at `127.0.0.1:6742` and speaks the protocol implemented in
//! [`crate::protocol`]. One client instance wraps one TCP connection; the
//! usual session is: `handshake` -> `enumerate` -> send packets -> drop.

use std::fmt;
use std::io::{ErrorKind, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, TcpStream};
use std::time::Duration;

use crate::protocol::{self, Controller};

/// 6742 = "ORGB" on a phone keypad.
pub const SERVER_ADDR: SocketAddr = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 6742));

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
        self.write(&protocol::request_protocol_version(protocol::MAX_PROTOCOL))?;
        match self.read_packet(protocol::pkt::PROTOCOL_VERSION, 0) {
            Ok(data) if data.len() == 4 => {
                let server_version = u32::from_le_bytes([data[0], data[1], data[2], data[3]]);
                Ok(server_version.min(protocol::MAX_PROTOCOL))
            }
            Ok(data) => Err(SdkError::Protocol(format!(
                "malformed protocol version response ({} bytes)",
                data.len()
            ))),
            Err(SdkError::Timeout) => Ok(0), // ancient servers never answer version requests
            Err(e) => Err(e),
        }
    }

    /// Enumerate every RGB controller the server knows about.
    pub fn enumerate(&mut self, proto: u32) -> Result<Vec<Controller>, SdkError> {
        self.write(&protocol::request_controller_count())?;
        let data = self.read_packet(protocol::pkt::CONTROLLER_COUNT, 0)?;
        let data: [u8; 4] = data
            .try_into()
            .map_err(|_| SdkError::Protocol("malformed controller count response".into()))?;
        let count = u32::from_le_bytes(data);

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

fn map_io_error(e: std::io::Error, context: &str) -> SdkError {
    match e.kind() {
        ErrorKind::WouldBlock | ErrorKind::TimedOut => SdkError::Timeout,
        _ => SdkError::Io(std::io::Error::new(e.kind(), format!("{context}: {e}"))),
    }
}
