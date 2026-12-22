//! OpenRGB SDK wire protocol (client side).
//!
//! This implements the parts of the OpenRGB network protocol that norgb
//! needs: protocol negotiation, device enumeration, and "make it dark"
//! operations. The authoritative wire format documentation is
//! `Documentation/OpenRGBSDK.md` in the OpenRGB repository.
//!
//! norgb negotiates protocol version 3: the highest version whose packet
//! layouts predate the per-zone mode split of version 6, which keeps the
//! parser small. OpenRGB servers (including 1.x) negotiate downwards, so this
//! works against every modern release. Protocol 0 (OpenRGB 0.3) is supported
//! on a best-effort basis as well.
//!
//! All integers on the wire are little-endian. Strings are `u16` byte length
//! (including the NUL terminator) followed by the bytes; colors are 4 bytes
//! (red, green, blue, unused).

/// Highest SDK protocol version this client speaks.
pub const MAX_PROTOCOL: u32 = 3;

/// Packet magic: every packet starts with "ORGB" ("ORGB" on a phone keypad = 6742).
pub const MAGIC: &[u8; 4] = b"ORGB";

/// Servers are not allowed to send packets larger than this.
pub const MAX_PACKET_SIZE: usize = 8 * 1024 * 1024;

/// Packet IDs (see the SDK documentation for the full table).
pub mod pkt {
    pub const CONTROLLER_COUNT: u32 = 0;
    pub const CONTROLLER_DATA: u32 = 1;
    pub const PROTOCOL_VERSION: u32 = 40;
    pub const CLIENT_NAME: u32 = 50;
    pub const UPDATE_LEDS: u32 = 1050;
    pub const UPDATE_MODE: u32 = 1101;
}

#[derive(Debug, Clone)]
pub struct Mode {
    pub name: String,
    pub value: i32,
    pub flags: u32,
    pub speed_min: u32,
    pub speed_max: u32,
    pub brightness_min: u32,
    pub brightness_max: u32,
    pub colors_min: u32,
    pub colors_max: u32,
    pub speed: u32,
    pub brightness: u32,
    pub direction: u32,
    pub color_mode: u32,
    pub colors: Vec<[u8; 3]>,
}

#[derive(Debug)]
pub struct Controller {
    pub index: u32,
    pub name: String,
    pub vendor: String,
    pub location: String,
    pub active_mode: i32,
    pub num_leds: u16,
    pub modes: Vec<Mode>,
}

// ---------------------------------------------------------------------------
// Encoding helpers
// ---------------------------------------------------------------------------

pub fn put_u16(buf: &mut Vec<u8>, x: u16) {
    buf.extend_from_slice(&x.to_le_bytes());
}

pub fn put_u32(buf: &mut Vec<u8>, x: u32) {
    buf.extend_from_slice(&x.to_le_bytes());
}

pub fn put_i32(buf: &mut Vec<u8>, x: i32) {
    buf.extend_from_slice(&x.to_le_bytes());
}

/// Length-prefixed string, length includes the NUL terminator.
pub fn put_str(buf: &mut Vec<u8>, s: &str) {
    let byte_len = s.len() + 1;
    debug_assert!(
        byte_len <= u16::MAX as usize,
        "string too long for the protocol's 16-bit length prefix"
    );
    put_u16(buf, u16::try_from(byte_len).unwrap_or(u16::MAX));
    buf.extend_from_slice(s.as_bytes());
    buf.push(0);
}

/// Wrap packet `data` for `dev` in the 16 byte packet header.
pub fn packet(dev: u32, id: u32, data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(16 + data.len());
    out.extend_from_slice(MAGIC);
    put_u32(&mut out, dev);
    put_u32(&mut out, id);
    put_u32(&mut out, data.len() as u32);
    out.extend_from_slice(data);
    out
}

pub fn set_client_name(name: &str) -> Vec<u8> {
    let mut data = Vec::new();
    data.extend_from_slice(name.as_bytes());
    data.push(0); // null-terminated string, no length prefix
    packet(0, pkt::CLIENT_NAME, &data)
}

pub fn request_protocol_version(client_max: u32) -> Vec<u8> {
    let mut data = Vec::new();
    put_u32(&mut data, client_max);
    packet(0, pkt::PROTOCOL_VERSION, &data)
}

pub fn request_controller_count() -> Vec<u8> {
    packet(0, pkt::CONTROLLER_COUNT, &[])
}

pub fn request_controller_data(dev: u32, proto: u32) -> Vec<u8> {
    let mut data = Vec::new();
    if proto >= 1 {
        // Protocol 1+ requests carry the agreed protocol version.
        put_u32(&mut data, proto);
    }
    packet(dev, pkt::CONTROLLER_DATA, &data)
}

/// Serialise a `Mode Data` block for `UPDATE_MODE`, with every color forced
/// to black. The fields are echoed back from the parsed device description so
/// the server's internal state stays consistent.
pub fn encode_mode(mode: &Mode, proto: u32) -> Vec<u8> {
    let mut b = Vec::new();
    put_str(&mut b, &mode.name);
    if proto < 6 {
        put_i32(&mut b, mode.value); // internal-use field, removed in protocol 6
    }
    put_u32(&mut b, mode.flags);
    put_u32(&mut b, mode.speed_min);
    put_u32(&mut b, mode.speed_max);
    if proto >= 3 {
        put_u32(&mut b, mode.brightness_min);
        put_u32(&mut b, mode.brightness_max);
    }
    put_u32(&mut b, mode.colors_min);
    put_u32(&mut b, mode.colors_max);
    put_u32(&mut b, mode.speed);
    if proto >= 3 {
        put_u32(&mut b, mode.brightness);
    }
    put_u32(&mut b, mode.direction);
    put_u32(&mut b, mode.color_mode);
    put_u16(&mut b, u16::try_from(mode.colors.len()).unwrap_or(u16::MAX));
    for _ in &mode.colors {
        put_u32(&mut b, 0); // black
    }
    b
}

/// Packet that applies mode `idx` (with blackened colors) to device `dev`.
///
/// OpenRGB validates that the embedded `data_size` equals the whole packet
/// payload (the field counts itself, the mode index, and the mode block).
pub fn update_mode(dev: u32, proto: u32, idx: usize, mode: &Mode) -> Vec<u8> {
    let mode_block = encode_mode(mode, proto);
    let mut data = Vec::new();
    put_u32(&mut data, (8 + mode_block.len()) as u32); // data_size (self-inclusive)
    put_u32(&mut data, idx as u32); // mode_idx
    data.extend_from_slice(&mode_block);
    packet(dev, pkt::UPDATE_MODE, &data)
}

/// Packet that paints every LED of device `dev` black in one go.
pub fn update_leds(dev: u32, num_leds: u16) -> Vec<u8> {
    let mut data = Vec::new();
    put_u32(&mut data, 6 + 4 * num_leds as u32); // data_size (self-inclusive)
    put_u16(&mut data, num_leds); // num_colors
    for _ in 0..num_leds {
        put_u32(&mut data, 0); // black
    }
    packet(dev, pkt::UPDATE_LEDS, &data)
}

// ---------------------------------------------------------------------------
// Parsing helpers
// ---------------------------------------------------------------------------

struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Reader { buf, pos: 0 }
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        let end = self.pos + n;
        if end > self.buf.len() {
            return Err(format!(
                "device data truncated: needed {} byte(s) at offset {}, only {} available",
                n,
                self.pos,
                self.buf.len() - self.pos
            ));
        }
        let slice = &self.buf[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    fn u16(&mut self) -> Result<u16, String> {
        let b = self.take(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }

    fn u32(&mut self) -> Result<u32, String> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn i32(&mut self) -> Result<i32, String> {
        Ok(self.u32()? as i32)
    }

    fn string(&mut self) -> Result<String, String> {
        let len = self.u16()? as usize;
        let bytes = self.take(len)?;
        Ok(String::from_utf8_lossy(bytes)
            .trim_end_matches('\0')
            .to_string())
    }

    fn done(&self) -> Result<(), String> {
        if self.pos == self.buf.len() {
            Ok(())
        } else {
            Err(format!(
                "device data has {} unexpected trailing byte(s)",
                self.buf.len() - self.pos
            ))
        }
    }
}

/// Parse the response to `REQUEST_CONTROLLER_DATA` into a [`Controller`].
///
/// `proto` is the negotiated protocol version; fields gated behind newer
/// versions are simply not present on the wire.
pub fn parse_device(data: &[u8], proto: u32, index: u32) -> Result<Controller, String> {
    let mut r = Reader::new(data);

    // The response block starts with its own size, then the device data.
    let _data_size = r.u32()?;
    let _type = r.i32()?; // device_type, unused here
    let name = r.string()?;
    let vendor = if proto >= 1 {
        r.string()?
    } else {
        String::new()
    };
    let _description = r.string()?;
    let _version = r.string()?;
    let _serial = r.string()?;
    let location = r.string()?;

    let num_modes = r.u16()?;
    let active_mode = r.i32()?;
    let mut modes = Vec::with_capacity(num_modes as usize);
    for _ in 0..num_modes {
        modes.push(parse_mode(&mut r, proto)?);
    }

    let num_zones = r.u16()?;
    for _ in 0..num_zones {
        parse_zone(&mut r, proto)?;
    }

    let num_leds = r.u16()?;
    for _ in 0..num_leds {
        let _led_name = r.string()?;
        if proto < 6 {
            let _led_value = r.u32()?;
        }
    }

    let num_colors = r.u16()?;
    for _ in 0..num_colors {
        r.take(4)?;
    }
    // Protocol 5+ additions (LED display names, controller flags) never apply
    // at the versions this client negotiates.

    r.done()?;

    Ok(Controller {
        index,
        name,
        vendor,
        location,
        active_mode,
        num_leds,
        modes,
    })
}

fn parse_mode(r: &mut Reader<'_>, proto: u32) -> Result<Mode, String> {
    let name = r.string()?;
    let value = if proto < 6 { r.i32()? } else { 0 };
    let flags = r.u32()?;
    let speed_min = r.u32()?;
    let speed_max = r.u32()?;
    let (brightness_min, brightness_max) = if proto >= 3 {
        (r.u32()?, r.u32()?)
    } else {
        (0, 0)
    };
    let colors_min = r.u32()?;
    let colors_max = r.u32()?;
    let speed = r.u32()?;
    let brightness = if proto >= 3 { r.u32()? } else { 0 };
    let direction = r.u32()?;
    let color_mode = r.u32()?;

    let num_colors = r.u16()?;
    let mut colors = Vec::with_capacity(num_colors as usize);
    for _ in 0..num_colors {
        let c = r.take(4)?;
        colors.push([c[0], c[1], c[2]]);
    }

    Ok(Mode {
        name,
        value,
        flags,
        speed_min,
        speed_max,
        brightness_min,
        brightness_max,
        colors_min,
        colors_max,
        speed,
        brightness,
        direction,
        color_mode,
        colors,
    })
}

fn parse_zone(r: &mut Reader<'_>, proto: u32) -> Result<(), String> {
    let _zone_name = r.string()?;
    let _zone_type = r.i32()?;
    let _leds_min = r.u32()?;
    let _leds_max = r.u32()?;
    let _leds_count = r.u32()?;
    let matrix_len = r.u16()? as usize;
    if matrix_len > 0 {
        r.take(matrix_len)?;
    }
    if proto >= 4 {
        let num_segments = r.u16()?;
        for _ in 0..num_segments {
            let _seg_name = r.string()?;
            let _seg_type = r.i32()?;
            let _seg_start = r.u32()?;
            let _seg_count = r.u32()?;
            if proto >= 6 {
                let seg_matrix_len = r.u16()? as usize;
                if seg_matrix_len > 0 {
                    r.take(seg_matrix_len)?;
                }
                let _seg_flags = r.u32()?;
            }
        }
    }
    if proto >= 5 {
        let _zone_flags = r.u32()?;
    }
    if proto >= 6 {
        let _zone_active_mode = r.i32()?;
        let num_zone_modes = r.u16()?;
        for _ in 0..num_zone_modes {
            parse_mode(r, proto)?;
        }
        let _zone_display_name = r.string()?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Blackout planning
// ---------------------------------------------------------------------------

/// How a device gets darkened, in order of preference.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Strategy {
    /// The device has a mode literally called "Off" — apply it.
    /// Hardware-side off is the cleanest option when it exists.
    OffMode(usize),
    /// No off mode: switch to "Direct" mode, then paint every LED black.
    DirectBlack(usize),
    /// No off/direct mode: switch to "Static" with a black color.
    StaticBlack(usize),
    /// Last resort: paint every LED black in whatever mode is active.
    BlackLeds,
}

/// Decide how a controller gets darkened.
pub fn plan(c: &Controller) -> Strategy {
    fn index_of(c: &Controller, name: &str) -> Option<usize> {
        c.modes
            .iter()
            .position(|m| m.name.trim().eq_ignore_ascii_case(name))
    }
    if let Some(i) = index_of(c, "off") {
        Strategy::OffMode(i)
    } else if let Some(i) = index_of(c, "direct") {
        Strategy::DirectBlack(i)
    } else if let Some(i) = index_of(c, "static") {
        Strategy::StaticBlack(i)
    } else {
        Strategy::BlackLeds
    }
}

impl Strategy {
    /// Human-readable description for logs and `--list`.
    pub fn describe(&self, c: &Controller) -> String {
        match self {
            Strategy::OffMode(i) => format!("mode \"{}\"", c.modes[*i].name),
            Strategy::DirectBlack(i) => format!("mode \"{}\" + LEDs black", c.modes[*i].name),
            Strategy::StaticBlack(i) => format!("mode \"{}\" with black color", c.modes[*i].name),
            Strategy::BlackLeds => "paint LEDs black".to_string(),
        }
    }

    /// The packets to send for this strategy.
    pub fn packets(&self, c: &Controller, proto: u32) -> Vec<Vec<u8>> {
        match self {
            Strategy::OffMode(i) => vec![update_mode(c.index, proto, *i, &c.modes[*i])],
            Strategy::DirectBlack(i) => {
                let mut v = vec![update_mode(c.index, proto, *i, &c.modes[*i])];
                if c.num_leds > 0 {
                    v.push(update_leds(c.index, c.num_leds));
                }
                v
            }
            Strategy::StaticBlack(i) => vec![update_mode(c.index, proto, *i, &c.modes[*i])],
            Strategy::BlackLeds => {
                if c.num_leds > 0 {
                    vec![update_leds(c.index, c.num_leds)]
                } else {
                    Vec::new()
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a synthetic Device Data block the way an OpenRGB server would at
    /// protocol 3: one zone, two LEDs, an "Off" and a "Static" mode.
    fn sample_device_v3() -> Vec<u8> {
        let mut b = Vec::new();
        put_u32(&mut b, 0); // data_size placeholder (parser ignores the value)
        put_i32(&mut b, 1); // type: mouse/etc, unused
        put_str(&mut b, "Test GPU");
        put_str(&mut b, "TestCorp"); // vendor (protocol 1+)
        put_str(&mut b, "a description");
        put_str(&mut b, "v1.0");
        put_str(&mut b, "SER123");
        put_str(&mut b, r"\\.\i2c-9");

        put_u16(&mut b, 2); // num_modes
        put_i32(&mut b, 1); // active_mode
                            // mode 0: "Off"
        put_str(&mut b, "Off");
        put_i32(&mut b, 0); // value (protocol < 6)
        put_u32(&mut b, 0); // flags
        put_u32(&mut b, 0); // speed_min
        put_u32(&mut b, 100); // speed_max
        put_u32(&mut b, 0); // brightness_min (protocol 3+)
        put_u32(&mut b, 100); // brightness_max
        put_u32(&mut b, 0); // colors_min
        put_u32(&mut b, 16); // colors_max
        put_u32(&mut b, 0); // speed
        put_u32(&mut b, 100); // brightness (protocol 3+)
        put_u32(&mut b, 0); // direction
        put_u32(&mut b, 0); // color_mode
        put_u16(&mut b, 0); // num colors
                            // mode 1: "Static" with one red color
        put_str(&mut b, "Static");
        put_i32(&mut b, 0); // value
        put_u32(&mut b, 0); // flags
        put_u32(&mut b, 0); // speed_min
        put_u32(&mut b, 100); // speed_max
        put_u32(&mut b, 0); // brightness_min
        put_u32(&mut b, 100); // brightness_max
        put_u32(&mut b, 1); // colors_min
        put_u32(&mut b, 16); // colors_max
        put_u32(&mut b, 0); // speed
        put_u32(&mut b, 100); // brightness
        put_u32(&mut b, 0); // direction
        put_u32(&mut b, 1); // color_mode
        put_u16(&mut b, 1); // num colors
        put_u32(&mut b, 0x00_00_FF); // red, green, blue, pad

        put_u16(&mut b, 1); // num_zones
        put_str(&mut b, "All"); // zone name
        put_i32(&mut b, 1); // zone type
        put_u32(&mut b, 0); // leds_min
        put_u32(&mut b, 2); // leds_max
        put_u32(&mut b, 2); // leds_count
        put_u16(&mut b, 0); // matrix map length

        put_u16(&mut b, 2); // num_leds
        put_str(&mut b, "LED 0");
        put_u32(&mut b, 0); // led value (protocol < 6)
        put_str(&mut b, "LED 1");
        put_u32(&mut b, 1);

        put_u16(&mut b, 0); // num_colors

        // fix up the data_size prefix: everything after the first 4 bytes
        let size = (b.len() - 4) as u32;
        b[0..4].copy_from_slice(&size.to_le_bytes());
        b
    }

    #[test]
    fn parses_device_block_v3() {
        let data = sample_device_v3();
        let c = parse_device(&data, 3, 4).expect("parse failed");
        assert_eq!(c.index, 4);
        assert_eq!(c.name, "Test GPU");
        assert_eq!(c.vendor, "TestCorp");
        assert_eq!(c.location, r"\\.\i2c-9");
        assert_eq!(c.active_mode, 1);
        assert_eq!(c.num_leds, 2);
        assert_eq!(c.modes.len(), 2);
        assert_eq!(c.modes[0].name, "Off");
        assert_eq!(c.modes[1].colors, vec![[0xFF, 0x00, 0x00]]);
        assert_eq!(c.modes[1].brightness, 100);
    }

    #[test]
    fn truncated_data_is_rejected() {
        let data = sample_device_v3();
        let err = parse_device(&data[..data.len() - 3], 3, 0).unwrap_err();
        assert!(err.contains("truncated"));
    }

    #[test]
    fn plan_prefers_off_mode() {
        let c = parse_device(&sample_device_v3(), 3, 0).unwrap();
        assert_eq!(plan(&c), Strategy::OffMode(0));
    }

    #[test]
    fn plan_falls_back_through_modes() {
        let mut c = parse_device(&sample_device_v3(), 3, 0).unwrap();
        c.modes.retain(|m| m.name != "Off");
        assert_eq!(plan(&c), Strategy::StaticBlack(0));
        c.modes.retain(|m| m.name != "Static");
        assert_eq!(plan(&c), Strategy::BlackLeds);
        c.modes.push(Mode {
            name: "Direct".into(),
            value: 0,
            flags: 0,
            speed_min: 0,
            speed_max: 0,
            brightness_min: 0,
            brightness_max: 0,
            colors_min: 0,
            colors_max: 0,
            speed: 0,
            brightness: 0,
            direction: 0,
            color_mode: 0,
            colors: Vec::new(),
        });
        assert_eq!(plan(&c), Strategy::DirectBlack(0));
    }

    #[test]
    fn update_mode_packet_is_self_consistent() {
        let c = parse_device(&sample_device_v3(), 3, 2).unwrap();
        let pkt = update_mode(2, 3, 1, &c.modes[1]);
        assert_eq!(&pkt[0..4], MAGIC);
        assert_eq!(u32::from_le_bytes(pkt[4..8].try_into().unwrap()), 2); // dev
        assert_eq!(
            u32::from_le_bytes(pkt[8..12].try_into().unwrap()),
            pkt::UPDATE_MODE
        );
        let size = u32::from_le_bytes(pkt[12..16].try_into().unwrap()) as usize;
        assert_eq!(size, pkt.len() - 16);
        // data_size field covers the entire payload, including itself
        let data_size = u32::from_le_bytes(pkt[16..20].try_into().unwrap()) as usize;
        assert_eq!(data_size, size);
        // the static mode keeps its single color, now black
        let tail = &pkt[pkt.len() - 4..];
        assert_eq!(tail, &[0, 0, 0, 0]);
    }

    #[test]
    fn update_leds_packet_paints_black() {
        let pkt = update_leds(7, 3);
        assert_eq!(&pkt[0..4], MAGIC);
        assert_eq!(u32::from_le_bytes(pkt[4..8].try_into().unwrap()), 7);
        assert_eq!(
            u32::from_le_bytes(pkt[8..12].try_into().unwrap()),
            pkt::UPDATE_LEDS
        );
        // payload = data_size(4) + num_colors(2) + 3 colors * 4
        assert_eq!(u32::from_le_bytes(pkt[12..16].try_into().unwrap()), 18);
        // data_size covers the entire payload, including itself: 4 + 2 + 4 * 3
        assert_eq!(u32::from_le_bytes(pkt[16..20].try_into().unwrap()), 18);
        assert_eq!(u16::from_le_bytes(pkt[20..22].try_into().unwrap()), 3);
        assert!(pkt[22..].iter().all(|&b| b == 0));
    }

    #[test]
    fn protocol_zero_omits_vendor_and_brightness() {
        // Build a protocol-0 style block: no vendor, no brightness fields.
        let mut b = Vec::new();
        put_u32(&mut b, 0); // data_size
        put_i32(&mut b, 1); // type
        put_str(&mut b, "Old Device");
        put_str(&mut b, "desc");
        put_str(&mut b, "");
        put_str(&mut b, "");
        put_str(&mut b, "");
        put_u16(&mut b, 1); // num_modes
        put_i32(&mut b, 0); // active
        put_str(&mut b, "Static");
        put_i32(&mut b, 0); // value
        put_u32(&mut b, 0); // flags
        put_u32(&mut b, 0); // speed_min
        put_u32(&mut b, 0); // speed_max
        put_u32(&mut b, 0); // colors_min
        put_u32(&mut b, 0); // colors_max
        put_u32(&mut b, 0); // speed
        put_u32(&mut b, 0); // direction
        put_u32(&mut b, 1); // color_mode
        put_u16(&mut b, 1); // colors
        put_u32(&mut b, 0x00_FF_00); // green
        put_u16(&mut b, 0); // zones
        put_u16(&mut b, 1); // leds
        put_str(&mut b, "LED 0");
        put_u32(&mut b, 0); // led value
        put_u16(&mut b, 0); // colors

        let c = parse_device(&b, 0, 0).expect("parse failed");
        assert_eq!(c.name, "Old Device");
        assert_eq!(c.vendor, "");
        assert_eq!(c.num_leds, 1);
        assert_eq!(plan(&c), Strategy::StaticBlack(0));
    }
}
