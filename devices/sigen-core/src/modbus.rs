//! A minimal, read-only Modbus TCP client.
//!
//! It only knows FC3 and FC4, both reads, so nothing can write to the
//! inverter by construction: [`FunctionCode`] has no other variants, and a
//! request can only be built from one. A test
//! (`tests/no_write_function_codes.rs`) also fails if a write function code
//! appears anywhere in the crate's source.
//!
//! The socket is behind the [`Transport`] trait, so the framing, the
//! transaction ID check and the error handling are tested without a
//! network.
//!
//! Note: *Firmware* ("a minimal read-only Modbus TCP client").

use std::fmt;
use std::io;

/// The Modbus TCP port.
pub const PORT: u16 = 502;

/// The most registers one read may ask for (Modbus application protocol,
/// section 6.3).
pub const MAX_READ_COUNT: u16 = 125;

/// The MBAP header: transaction ID, protocol ID, length and unit ID.
const MBAP_LEN: usize = 2 + 2 + 2 + 1;

/// A read request's PDU: the function code, the address and the count.
const REQUEST_PDU_LEN: usize = 1 + 2 + 2;

/// The largest PDU a Modbus TCP frame can carry.
const MAX_PDU_LEN: usize = 253;

/// Bit 7 of the function code byte marks an exception response.
const EXCEPTION_FLAG: u8 = 0x80;

/// The only two Modbus functions this crate knows: both are reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FunctionCode {
    /// FC3, for holding (`rw`) registers.
    ReadHoldingRegisters = 3,
    /// FC4, for input (`ro`) registers.
    ReadInputRegisters = 4,
}

impl FunctionCode {
    /// Both of them.
    pub const ALL: [Self; 2] = [Self::ReadHoldingRegisters, Self::ReadInputRegisters];

    /// The function code byte.
    pub fn code(self) -> u8 {
        self as u8
    }
}

/// Where the inverter's Modbus server is.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Endpoint {
    /// Its address.
    pub host: String,
    /// Its port, [`PORT`] on a real device.
    pub port: u16,
}

impl Endpoint {
    /// `host` on the standard port.
    pub fn new(host: impl Into<String>) -> Self {
        Self {
            host: host.into(),
            port: PORT,
        }
    }
}

impl fmt::Display for Endpoint {
    /// The host alone on the standard port, otherwise `host:port`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.port == PORT {
            f.write_str(&self.host)
        } else {
            write!(f, "{}:{}", self.host, self.port)
        }
    }
}

/// One TCP connection to a Modbus server. The firmware implements it with
/// the ESP-IDF socket API, and the tests with in-process fakes.
pub trait Transport {
    /// Opens a connection to `endpoint`, closing any that's open. The
    /// timeout applies to the connect and to every read and write on the
    /// connection afterwards. Implementations should also set `TCP_NODELAY`.
    fn connect(&mut self, endpoint: &Endpoint, timeout_ms: u32) -> io::Result<()>;

    /// Writes all of `bytes`.
    fn write_all(&mut self, bytes: &[u8]) -> io::Result<()>;

    /// Fills `buf`, or fails (including on a timeout or the peer closing).
    fn read_exact(&mut self, buf: &mut [u8]) -> io::Result<()>;

    /// Closes the connection. Does nothing if none is open.
    fn close(&mut self);
}

/// A read of `count` registers from `address`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReadRequest {
    /// The unit (slave) ID.
    pub unit: u8,
    /// FC3 or FC4.
    pub function: FunctionCode,
    /// The first register.
    pub address: u16,
    /// How many registers, 1 to [`MAX_READ_COUNT`].
    pub count: u16,
}

impl ReadRequest {
    /// The whole frame: the MBAP header followed by the PDU.
    pub fn encode(&self, transaction_id: u16) -> [u8; MBAP_LEN + REQUEST_PDU_LEN] {
        let length = (1 + REQUEST_PDU_LEN) as u16;
        let mut frame = [0; MBAP_LEN + REQUEST_PDU_LEN];
        frame[0..2].copy_from_slice(&transaction_id.to_be_bytes());
        // Bytes 2 and 3 are the protocol ID, which is 0 for Modbus.
        frame[4..6].copy_from_slice(&length.to_be_bytes());
        frame[6] = self.unit;
        frame[7] = self.function.code();
        frame[8..10].copy_from_slice(&self.address.to_be_bytes());
        frame[10..12].copy_from_slice(&self.count.to_be_bytes());
        frame
    }

    /// The number of data bytes a successful response carries.
    pub fn response_bytes(&self) -> usize {
        usize::from(self.count) * 2
    }
}

/// Why a read failed.
#[derive(Debug)]
pub enum ReadError {
    /// The device answered with an exception. Retrying won't help, and the
    /// connection is still good.
    Exception(u8),
    /// The response didn't make sense: the wrong transaction ID, unit or
    /// function, or a bad length. The connection has been closed, since
    /// what's left in it can't be trusted.
    Protocol(String),
    /// The socket failed or timed out. The connection has been closed.
    Io(io::Error),
    /// There was no connection to read on.
    NotConnected,
}

impl ReadError {
    /// Whether the connection is gone after this error.
    pub fn closed_connection(&self) -> bool {
        !matches!(self, Self::Exception(_))
    }
}

impl fmt::Display for ReadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Exception(code) => write!(f, "exception {code} ({})", exception_name(*code)),
            Self::Protocol(why) => write!(f, "bad response: {why}"),
            Self::Io(error) => write!(f, "{error}"),
            Self::NotConnected => f.write_str("not connected"),
        }
    }
}

impl std::error::Error for ReadError {}

/// The standard name of an exception code.
pub fn exception_name(code: u8) -> &'static str {
    match code {
        1 => "illegal function",
        2 => "illegal data address",
        3 => "illegal data value",
        4 => "server device failure",
        6 => "server device busy",
        _ => "unknown",
    }
}

/// Checks a response's MBAP header against the request it answers, and
/// returns the length of the PDU that follows.
pub fn check_header(
    header: &[u8; MBAP_LEN],
    transaction_id: u16,
    request: &ReadRequest,
) -> Result<usize, ReadError> {
    let got_tid = u16::from_be_bytes([header[0], header[1]]);
    let protocol = u16::from_be_bytes([header[2], header[3]]);
    let length = usize::from(u16::from_be_bytes([header[4], header[5]]));
    let unit = header[6];
    let bad = |why: String| Err(ReadError::Protocol(why));
    if got_tid != transaction_id {
        return bad(format!(
            "transaction ID {got_tid}, expected {transaction_id}"
        ));
    }
    if protocol != 0 {
        return bad(format!("protocol ID {protocol}, expected 0"));
    }
    if unit != request.unit {
        return bad(format!("unit {unit}, expected {}", request.unit));
    }
    // The length counts the unit ID and the PDU.
    if !(1 + 2..=1 + MAX_PDU_LEN).contains(&length) {
        return bad(format!("length {length} is out of range"));
    }
    Ok(length - 1)
}

/// Decodes a response's PDU into the register bytes it carries.
pub fn decode_pdu(pdu: &[u8], request: &ReadRequest) -> Result<Vec<u8>, ReadError> {
    let bad = |why: String| Err(ReadError::Protocol(why));
    let function = request.function.code();
    match pdu {
        [code, exception] if *code == function | EXCEPTION_FLAG => {
            Err(ReadError::Exception(*exception))
        }
        [code, ..] if *code != function => bad(format!(
            "function {code} in the response, expected {function}"
        )),
        [_, byte_count, data @ ..] => {
            let expected = request.response_bytes();
            if usize::from(*byte_count) != expected || data.len() != expected {
                return bad(format!(
                    "{} data bytes (byte count {byte_count}), expected {expected}",
                    data.len()
                ));
            }
            Ok(data.to_vec())
        }
        _ => bad("the response is too short".to_owned()),
    }
}

/// The client's state on one connection: the transaction counter, and when
/// the connection was opened.
///
/// It doesn't own the [`Transport`], so the state machines around it can
/// use the same one for rediscovery. It doesn't reconnect by itself either:
/// the state machines around it decide when to, with backoff.
#[derive(Debug)]
pub struct Client {
    endpoint: Endpoint,
    timeout_ms: u32,
    transaction_id: u16,
    connected_at_ms: Option<u64>,
}

impl Client {
    /// A client for `endpoint`, not yet connected.
    pub fn new(endpoint: Endpoint, timeout_ms: u32) -> Self {
        Self {
            endpoint,
            timeout_ms,
            transaction_id: 0,
            connected_at_ms: None,
        }
    }

    /// Where it connects to.
    pub fn endpoint(&self) -> &Endpoint {
        &self.endpoint
    }

    /// Points it at another endpoint, closing the connection if it's open.
    pub fn set_endpoint(&mut self, transport: &mut impl Transport, endpoint: Endpoint) {
        self.close(transport);
        self.endpoint = endpoint;
    }

    /// Whether a connection is open.
    pub fn is_connected(&self) -> bool {
        self.connected_at_ms.is_some()
    }

    /// How long the open connection has been open, or `None` if there
    /// isn't one. The hourly recycle checks this, so it can't recycle a
    /// connection that doesn't exist (FINDINGS 42).
    pub fn connection_age_ms(&self, now_ms: u64) -> Option<u64> {
        self.connected_at_ms.map(|at| now_ms.saturating_sub(at))
    }

    /// Opens a connection, closing any that's open.
    pub fn connect(&mut self, transport: &mut impl Transport, now_ms: u64) -> io::Result<()> {
        self.close(transport);
        transport.connect(&self.endpoint, self.timeout_ms)?;
        self.connected_at_ms = Some(now_ms);
        Ok(())
    }

    /// Closes the connection, if one is open.
    pub fn close(&mut self, transport: &mut impl Transport) {
        if self.connected_at_ms.take().is_some() {
            transport.close();
        }
    }

    /// Reads a block of registers on the open connection, returning its
    /// bytes.
    ///
    /// Any error but an exception closes the connection. After a timeout a
    /// late reply could still arrive, and a fresh connection is the only way
    /// to be sure it isn't read as the answer to the next request.
    pub fn read(
        &mut self,
        transport: &mut impl Transport,
        request: &ReadRequest,
    ) -> Result<Vec<u8>, ReadError> {
        if !self.is_connected() {
            return Err(ReadError::NotConnected);
        }
        assert!(
            (1..=MAX_READ_COUNT).contains(&request.count),
            "a read of {} registers",
            request.count
        );
        self.transaction_id = self.transaction_id.wrapping_add(1);
        let tid = self.transaction_id;
        let result = Self::exchange(transport, request, tid);
        if result.as_ref().is_err_and(ReadError::closed_connection) {
            self.close(transport);
        }
        result
    }

    fn exchange(
        transport: &mut impl Transport,
        request: &ReadRequest,
        tid: u16,
    ) -> Result<Vec<u8>, ReadError> {
        transport
            .write_all(&request.encode(tid))
            .map_err(ReadError::Io)?;
        let mut header = [0; MBAP_LEN];
        transport.read_exact(&mut header).map_err(ReadError::Io)?;
        let pdu_len = check_header(&header, tid, request)?;
        let mut pdu = vec![0; pdu_len];
        transport.read_exact(&mut pdu).map_err(ReadError::Io)?;
        decode_pdu(&pdu, request)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;

    use super::*;

    /// A transport that records what's written and replays canned bytes.
    #[derive(Default)]
    struct Canned {
        written: Vec<u8>,
        replies: VecDeque<u8>,
        open: bool,
        closes: usize,
        fail_connect: bool,
    }

    impl Transport for Canned {
        fn connect(&mut self, endpoint: &Endpoint, _timeout_ms: u32) -> io::Result<()> {
            assert_eq!(endpoint.host, "127.0.0.1", "tests only use loopback");
            if self.fail_connect {
                return Err(io::Error::from(io::ErrorKind::ConnectionRefused));
            }
            self.open = true;
            Ok(())
        }

        fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
            assert!(self.open);
            self.written.extend_from_slice(bytes);
            Ok(())
        }

        fn read_exact(&mut self, buf: &mut [u8]) -> io::Result<()> {
            assert!(self.open);
            if self.replies.len() < buf.len() {
                return Err(io::Error::from(io::ErrorKind::TimedOut));
            }
            for b in buf {
                *b = self.replies.pop_front().unwrap();
            }
            Ok(())
        }

        fn close(&mut self) {
            self.open = false;
            self.closes += 1;
        }
    }

    const SOC: ReadRequest = ReadRequest {
        unit: 247,
        function: FunctionCode::ReadInputRegisters,
        address: 30014,
        count: 2,
    };

    fn reply(tid: u16, unit: u8, pdu: &[u8]) -> Vec<u8> {
        let mut out = tid.to_be_bytes().to_vec();
        out.extend_from_slice(&[0, 0]);
        out.extend_from_slice(&(pdu.len() as u16 + 1).to_be_bytes());
        out.push(unit);
        out.extend_from_slice(pdu);
        out
    }

    fn connected(replies: &[u8]) -> (Client, Canned) {
        let mut transport = Canned {
            replies: replies.iter().copied().collect(),
            ..Canned::default()
        };
        let mut client = Client::new(
            Endpoint {
                host: "127.0.0.1".to_owned(),
                port: 1502,
            },
            2000,
        );
        client.connect(&mut transport, 1_000).unwrap();
        (client, transport)
    }

    #[test]
    fn a_request_is_an_mbap_header_and_a_read_pdu() {
        assert_eq!(
            SOC.encode(0x1234),
            [
                0x12, 0x34, // transaction ID
                0, 0, // protocol ID
                0, 6,   // length: unit ID and PDU
                247, // unit
                4,   // FC4
                0x75, 0x3E, // 30014
                0, 2, // 2 registers
            ]
        );
        let holding = ReadRequest {
            function: FunctionCode::ReadHoldingRegisters,
            ..SOC
        };
        assert_eq!(holding.encode(1)[7], 3);
    }

    #[test]
    fn every_request_the_client_can_build_is_a_read() {
        // Exhaustive: adding a variant to FunctionCode breaks this match.
        for function in FunctionCode::ALL {
            let code = match function {
                FunctionCode::ReadHoldingRegisters => 3,
                FunctionCode::ReadInputRegisters => 4,
            };
            assert_eq!(function.code(), code);
            let request = ReadRequest { function, ..SOC };
            assert_eq!(request.encode(7)[7], code);
        }
    }

    #[test]
    fn reads_a_block() {
        let (mut client, mut transport) =
            connected(&reply(1, 247, &[4, 4, 0x03, 0x11, 0x00, 0x2A]));
        let bytes = client.read(&mut transport, &SOC).unwrap();
        assert_eq!(bytes, [0x03, 0x11, 0x00, 0x2A]);
        assert_eq!(transport.written, SOC.encode(1));
        assert!(client.is_connected());
    }

    #[test]
    fn transaction_ids_count_up_and_wrap() {
        let mut replies = Vec::new();
        for tid in 1..=3 {
            replies.extend(reply(tid, 247, &[4, 4, 0, 0, 0, 0]));
        }
        let (mut client, mut transport) = connected(&replies);
        for _ in 0..3 {
            client.read(&mut transport, &SOC).unwrap();
        }
        assert_eq!(&transport.written[24..26], [0, 3]);

        client.transaction_id = u16::MAX;
        transport.replies.extend(reply(0, 247, &[4, 4, 0, 0, 0, 0]));
        client.read(&mut transport, &SOC).unwrap();
    }

    #[test]
    fn an_exception_keeps_the_connection() {
        // Exception 2: the span doesn't start and end on field boundaries.
        let (mut client, mut transport) = connected(&reply(1, 247, &[0x84, 2]));
        let err = client.read(&mut transport, &SOC).unwrap_err();
        assert!(matches!(err, ReadError::Exception(2)), "{err}");
        assert_eq!(err.to_string(), "exception 2 (illegal data address)");
        assert!(client.is_connected());
        assert_eq!(transport.closes, 0);
    }

    #[test]
    fn a_stale_transaction_id_closes_the_connection() {
        // A late reply to an earlier request.
        let (mut client, mut transport) = connected(&reply(9, 247, &[4, 4, 0, 0, 0, 0]));
        let err = client.read(&mut transport, &SOC).unwrap_err();
        assert!(
            err.to_string().contains("transaction ID 9, expected 1"),
            "{err}"
        );
        assert!(!client.is_connected());
        assert_eq!(transport.closes, 1);
    }

    #[test]
    fn bad_responses_close_the_connection() {
        for (name, frame) in [
            ("wrong unit", reply(1, 1, &[4, 4, 0, 0, 0, 0])),
            ("wrong function", reply(1, 247, &[3, 4, 0, 0, 0, 0])),
            ("wrong byte count", reply(1, 247, &[4, 2, 0, 0])),
            ("short data", reply(1, 247, &[4, 4, 0, 0])),
            ("too short", reply(1, 247, &[4])),
            (
                "wrong protocol",
                [vec![0, 1, 0, 1, 0, 7, 247], vec![4, 4, 0, 0, 0, 0]].concat(),
            ),
            ("zero length", vec![0, 1, 0, 0, 0, 0, 247]),
        ] {
            let (mut client, mut transport) = connected(&frame);
            let err = client.read(&mut transport, &SOC).unwrap_err();
            assert!(matches!(err, ReadError::Protocol(_)), "{name}: {err}");
            assert!(!client.is_connected(), "{name}");
        }
    }

    #[test]
    fn a_timeout_closes_the_connection() {
        let (mut client, mut transport) = connected(&[0, 1, 0]);
        let err = client.read(&mut transport, &SOC).unwrap_err();
        assert!(matches!(err, ReadError::Io(_)), "{err}");
        assert!(!client.is_connected());
        assert_eq!(client.connection_age_ms(5_000), None);
    }

    #[test]
    fn reading_without_a_connection_fails_without_touching_the_socket() {
        let mut transport = Canned::default();
        let mut client = Client::new(Endpoint::new("127.0.0.1"), 2000);
        assert!(matches!(
            client.read(&mut transport, &SOC),
            Err(ReadError::NotConnected)
        ));
        assert!(transport.written.is_empty());
        // Closing nothing doesn't call the transport.
        client.close(&mut transport);
        assert_eq!(transport.closes, 0);
    }

    #[test]
    fn a_failed_connect_leaves_it_disconnected() {
        let mut transport = Canned {
            fail_connect: true,
            ..Canned::default()
        };
        let mut client = Client::new(Endpoint::new("127.0.0.1"), 2000);
        assert!(client.connect(&mut transport, 0).is_err());
        assert!(!client.is_connected());
    }

    #[test]
    fn connection_age_counts_from_the_connect() {
        let (client, _) = connected(&[]);
        assert_eq!(client.connection_age_ms(4_500), Some(3_500));
    }

    #[test]
    fn endpoints_show_the_port_only_when_it_is_not_502() {
        assert_eq!(
            Endpoint::new("inverter.example.invalid").to_string(),
            "inverter.example.invalid"
        );
        let fake = Endpoint {
            host: "127.0.0.1".to_owned(),
            port: 1502,
        };
        assert_eq!(fake.to_string(), "127.0.0.1:1502");
    }
}
