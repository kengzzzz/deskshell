//! Megatec requests and replies: the `Q1` status, the `F` rating and a rough charge.

/// The only requests deskshell sends. `S` and `C` switch the UPS outputs, `T` starts a
/// test and a bare `Q` toggles the beeper, so none of them can be written here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Query {
    Status,
    Rating,
}

impl Query {
    pub fn bytes(self) -> &'static [u8] {
        match self {
            Self::Status => b"Q1\r",
            Self::Rating => b"F\r",
        }
    }

    /// The first byte of its reply.
    pub fn reply_start(self) -> u8 {
        match self {
            Self::Status => b'(',
            Self::Rating => b'#',
        }
    }
}

/// A `Q1` reply. A field the UPS sends as dashes is `None`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Status {
    pub input_volts: Option<f32>,
    pub fault_volts: Option<f32>,
    pub output_volts: Option<f32>,
    pub load: Option<f32>,
    pub frequency: Option<f32>,
    /// Per cell on most UPSes, the whole pack on some.
    pub battery_volts: Option<f32>,
    pub temperature: Option<f32>,
    /// b7 down to b0, as sent.
    pub bits: u8,
}

impl Status {
    pub const ON_BATTERY: u8 = 1 << 7;
    pub const BATTERY_LOW: u8 = 1 << 6;
    pub const BYPASS: u8 = 1 << 5;
    pub const FAILED: u8 = 1 << 4;

    pub fn has(&self, bit: u8) -> bool {
        self.bits & bit != 0
    }
}

/// An `F` reply.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rating {
    pub volts: Option<f32>,
    pub current: Option<f32>,
    pub battery_volts: Option<f32>,
    pub frequency: Option<f32>,
}

/// Takes the bytes before the `\r`. Anything but the exact layout is no reply, so a partial
/// or stale line never sets a bit.
pub fn parse_status(reply: &[u8]) -> Option<Status> {
    let text = std::str::from_utf8(reply).ok()?;
    let [input, fault, output, load, frequency, battery, temperature, bits] =
        fields(text.strip_prefix('(')?)?;
    if bits.len() != 8
        || !bits
            .bytes()
            .all(|bit| matches!(bit, b'0' | b'1'))
    {
        return None;
    }
    Some(Status {
        input_volts: number(input)?,
        fault_volts: number(fault)?,
        output_volts: number(output)?,
        load: number(load)?,
        frequency: number(frequency)?,
        battery_volts: number(battery)?,
        temperature: number(temperature)?,
        bits: u8::from_str_radix(bits, 2).ok()?,
    })
}

pub fn parse_rating(reply: &[u8]) -> Option<Rating> {
    let text = std::str::from_utf8(reply).ok()?;
    let [volts, current, battery, frequency] = fields(text.strip_prefix('#')?)?;
    Some(Rating {
        volts: number(volts)?,
        current: number(current)?,
        battery_volts: number(battery)?,
        frequency: number(frequency)?,
    })
}

fn fields<const N: usize>(text: &str) -> Option<[&str; N]> {
    let mut parts = text.split(' ');
    let mut out = [""; N];
    for slot in &mut out {
        *slot = parts.next()?;
    }
    parts.next().is_none().then_some(out)
}

/// `None` for a field that is not a number, `Some(None)` for a missing value.
fn number(field: &str) -> Option<Option<f32>> {
    let digits = field
        .bytes()
        .filter(u8::is_ascii_digit)
        .count();
    let dots = field
        .bytes()
        .filter(|&byte| byte == b'.')
        .count();
    let dashes = field
        .bytes()
        .filter(|&byte| byte == b'-')
        .count();
    if digits + dots + dashes != field.len() || field.is_empty() {
        None
    } else if digits == 0 && dashes > 0 {
        Some(None)
    } else if dashes == 0 && digits > 0 && dots <= 1 {
        field.parse().ok().map(Some)
    } else {
        None
    }
}

/// The nominal cell voltage of a lead-acid battery.
const CELL_VOLTS: f32 = 2.0;
/// NUT's guess for empty, 104/120 of the nominal voltage.
const EMPTY_CELL: f32 = CELL_VOLTS * 104.0 / 120.0;
/// A full battery on a light load once the float charge has drained, as measured on the real
/// UPS. NUT's 130/120 sits above it, so a full battery read about 78%.
const FULL_CELL: f32 = 2.07;
/// Below this a reading is per cell.
const PER_CELL_MAX: f32 = 3.0;

/// A rough percent. Only meaningful on battery, since the float charge on mains reads above
/// full.
pub fn charge(battery_volts: f32, rating: Option<&Rating>) -> Option<u8> {
    let cell = if battery_volts < PER_CELL_MAX {
        battery_volts
    } else {
        let cells = (rating?.battery_volts? / CELL_VOLTS).round();
        if cells < 1.0 {
            return None;
        }
        battery_volts / cells
    };
    if !cell.is_finite() || cell <= 0.0 {
        return None;
    }
    let fraction = ((cell - EMPTY_CELL) / (FULL_CELL - EMPTY_CELL)).clamp(0.0, 1.0);
    Some((fraction * 100.0).round() as u8)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ON_MAINS: &[u8] = b"(243.2 243.4 229.8 000 49.8 2.26 27.0 00000000";

    #[test]
    fn reads_the_real_status_reply() {
        let status = parse_status(ON_MAINS).unwrap();
        assert_eq!(status.input_volts, Some(243.2));
        assert_eq!(status.fault_volts, Some(243.4));
        assert_eq!(status.output_volts, Some(229.8));
        assert_eq!(status.load, Some(0.0));
        assert_eq!(status.frequency, Some(49.8));
        assert_eq!(status.battery_volts, Some(2.26));
        assert_eq!(status.temperature, Some(27.0));
        assert_eq!(status.bits, 0);
        assert!(!status.has(Status::ON_BATTERY));
    }

    #[test]
    fn reads_the_bits_from_b7_down() {
        let status = parse_status(b"(000.0 000.0 229.8 012 49.8 1.95 27.5 11000000").unwrap();
        assert!(status.has(Status::ON_BATTERY));
        assert!(status.has(Status::BATTERY_LOW));
        assert!(!status.has(Status::BYPASS));
        assert!(!status.has(Status::FAILED));
        let status = parse_status(b"(243.2 243.4 229.8 000 49.8 2.26 27.0 00110001").unwrap();
        assert!(status.has(Status::BYPASS));
        assert!(status.has(Status::FAILED));
        assert!(!status.has(Status::ON_BATTERY));
    }

    #[test]
    fn dashes_are_a_missing_value() {
        let status = parse_status(b"(243.2 243.4 229.8 000 49.8 2.26 --.- 00000000").unwrap();
        assert_eq!(status.temperature, None);
    }

    #[test]
    fn rejects_anything_but_the_exact_layout() {
        for broken in [
            &b""[..],
            b"(",
            b"243.2 243.4 229.8 000 49.8 2.26 27.0 00000000",
            b"(243.2 243.4 229.8 000 49.8 2.26 27.0 0000000",
            b"(243.2 243.4 229.8 000 49.8 2.26 27.0 000000000",
            b"(243.2 243.4 229.8 000 49.8 2.26 27.0 00000020",
            b"(243.2 243.4 229.8 000 49.8 2.26 27.0",
            b"(243.2 243.4 229.8 000 49.8 2.26 27.0 00000000 ",
            b"(243.2  243.4 229.8 000 49.8 2.26 27.0 00000000",
            b"(243.2 243.4 229.8 000 49.8 2.26 27.0 11000000(243.2",
            b"(243.2 24x.4 229.8 000 49.8 2.26 27.0 00000000",
            b"(243.2 2.4.4 229.8 000 49.8 2.26 27.0 00000000",
            b"(243.2 -1.0 229.8 000 49.8 2.26 27.0 00000000",
            b"(243.2 243.4 229.8 000 49.8 2.26 27.0 0000\xff000",
            b"(000.0 243.4 229.8 000 49.8 1.75 27.0 \x001000000",
            b"(000.0 243.4 229.8 000 49.8 1.75 27.0 1\x00000000",
            b"(000.0 243.4 229.8 000 49.8 1.\x005 27.0 11000000",
            b"#220.0 013 72.00 50.0",
        ] {
            assert_eq!(
                parse_status(broken),
                None,
                "{:?}",
                String::from_utf8_lossy(broken)
            );
        }
    }

    #[test]
    fn reads_the_real_rating_reply() {
        assert_eq!(
            parse_rating(b"#220.0 013 72.00 50.0"),
            Some(Rating {
                volts: Some(220.0),
                current: Some(13.0),
                battery_volts: Some(72.0),
                frequency: Some(50.0),
            })
        );
        assert_eq!(parse_rating(b"#220.0 013 72.00"), None);
        assert_eq!(parse_rating(ON_MAINS), None);
    }

    #[test]
    fn charge_runs_from_empty_to_full_per_cell() {
        assert_eq!(
            charge(2.26, None),
            Some(100),
            "the float charge on mains"
        );
        assert_eq!(
            charge(2.21, None),
            Some(100),
            "the first read on battery"
        );
        assert_eq!(
            charge(2.07, None),
            Some(100),
            "a full battery under load"
        );
        assert_eq!(charge(1.95, None), Some(64));
        assert_eq!(charge(1.74, None), Some(2));
        assert_eq!(charge(1.60, None), Some(0));
        assert_eq!(charge(0.0, None), None);
    }

    #[test]
    fn a_pack_reading_needs_the_rating() {
        let rating = parse_rating(b"#220.0 013 72.00 50.0").unwrap();
        assert_eq!(charge(70.2, None), None);
        assert_eq!(charge(70.2, Some(&rating)), Some(64), "36 cells");
        let blank = Rating { battery_volts: None, ..rating };
        assert_eq!(charge(70.2, Some(&blank)), None);
    }

    #[test]
    fn only_safe_requests_exist() {
        assert_eq!(Query::Status.bytes(), b"Q1\r");
        assert_eq!(Query::Rating.bytes(), b"F\r");
    }
}
