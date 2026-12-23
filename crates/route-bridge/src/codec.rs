use std::error::Error;
use std::fmt;
use std::io::{self, Read, Write};

pub const MAGIC: &[u8; 8] = b"DENRTE01";
pub const MAX_DATA_BYTES: usize = 65_536;
pub const MAX_ERROR_BYTES: usize = 1_024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameType {
    Open = 1,
    Data = 2,
    Close = 3,
    Error = 4,
}

impl FrameType {
    pub const fn code(self) -> u8 {
        self as u8
    }

    pub fn from_code(code: u8) -> Result<Self, CodecError> {
        match code {
            1 => Ok(Self::Open),
            2 => Ok(Self::Data),
            3 => Ok(Self::Close),
            4 => Ok(Self::Error),
            _ => Err(CodecError::Invalid(format!("unknown frame type {code}"))),
        }
    }
}

impl From<FrameType> for u8 {
    fn from(kind: FrameType) -> Self {
        kind.code()
    }
}

impl TryFrom<u8> for FrameType {
    type Error = CodecError;

    fn try_from(code: u8) -> Result<Self, CodecError> {
        Self::from_code(code)
    }
}

#[derive(Debug)]
pub enum CodecError {
    Eof,
    Io(std::io::Error),
    Invalid(String),
    Utf8(std::string::FromUtf8Error),
}

impl fmt::Display for CodecError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Eof => write!(formatter, "end of file"),
            Self::Io(error) => write!(formatter, "I/O error: {error}"),
            Self::Invalid(message) => write!(formatter, "invalid data: {message}"),
            Self::Utf8(error) => write!(formatter, "invalid UTF-8: {error}"),
        }
    }
}

impl Error for CodecError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            Self::Utf8(error) => Some(error),
            Self::Eof | Self::Invalid(_) => None,
        }
    }
}

impl From<std::io::Error> for CodecError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<std::string::FromUtf8Error> for CodecError {
    fn from(error: std::string::FromUtf8Error) -> Self {
        Self::Utf8(error)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub kind: FrameType,
    pub connection_id: u32,
    pub payload: Vec<u8>,
}

impl Frame {
    pub fn new(kind: FrameType, connection_id: u32, payload: Vec<u8>) -> Result<Self, CodecError> {
        let frame = Self {
            kind,
            connection_id,
            payload,
        };
        validate_frame(&frame)?;
        Ok(frame)
    }

    pub fn open(connection_id: u32) -> Result<Self, CodecError> {
        Self::new(FrameType::Open, connection_id, Vec::new())
    }

    pub fn data(connection_id: u32, payload: impl AsRef<[u8]>) -> Result<Self, CodecError> {
        Self::new(FrameType::Data, connection_id, payload.as_ref().to_vec())
    }

    pub fn close(connection_id: u32) -> Result<Self, CodecError> {
        Self::new(FrameType::Close, connection_id, Vec::new())
    }

    pub fn error(connection_id: u32, payload: impl AsRef<[u8]>) -> Result<Self, CodecError> {
        Self::new(FrameType::Error, connection_id, payload.as_ref().to_vec())
    }
}

fn read_initial_byte(reader: &mut impl Read) -> Result<Option<u8>, CodecError> {
    let mut byte = [0u8; 1];
    loop {
        match reader.read(&mut byte) {
            Ok(0) => return Ok(None),
            Ok(_) => return Ok(Some(byte[0])),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(CodecError::Io(error)),
        }
    }
}

fn validate_header(
    kind: FrameType,
    connection_id: u32,
    payload_len: u32,
) -> Result<(), CodecError> {
    if connection_id == 0 {
        return Err(CodecError::Invalid(
            "connection id must be nonzero".to_string(),
        ));
    }
    match kind {
        FrameType::Open | FrameType::Close => {
            if payload_len != 0 {
                return Err(CodecError::Invalid(
                    "OPEN and CLOSE payloads must be empty".to_string(),
                ));
            }
        }
        FrameType::Data => {
            if payload_len == 0 || payload_len > MAX_DATA_BYTES as u32 {
                return Err(CodecError::Invalid(
                    "DATA payload length must be in 1..=65536".to_string(),
                ));
            }
        }
        FrameType::Error => {
            if payload_len == 0 || payload_len > MAX_ERROR_BYTES as u32 {
                return Err(CodecError::Invalid(
                    "ERROR payload length must be in 1..=1024".to_string(),
                ));
            }
        }
    }
    Ok(())
}

fn validate_frame(frame: &Frame) -> Result<u32, CodecError> {
    let payload_len = u32::try_from(frame.payload.len()).map_err(|_| {
        CodecError::Invalid("payload length does not fit in the header".to_string())
    })?;
    validate_header(frame.kind, frame.connection_id, payload_len)?;
    if frame.kind == FrameType::Error {
        String::from_utf8(frame.payload.clone())?;
    }
    Ok(payload_len)
}

pub fn read_magic(reader: &mut impl Read) -> Result<(), CodecError> {
    let Some(first) = read_initial_byte(reader)? else {
        return Err(CodecError::Eof);
    };
    let mut magic = [0u8; 8];
    magic[0] = first;
    reader.read_exact(&mut magic[1..])?;
    if &magic != MAGIC {
        return Err(CodecError::Invalid("magic mismatch".to_string()));
    }
    Ok(())
}

pub fn write_magic(writer: &mut impl Write) -> Result<(), CodecError> {
    writer.write_all(MAGIC)?;
    writer.flush()?;
    Ok(())
}

pub fn read_frame(reader: &mut impl Read) -> Result<Frame, CodecError> {
    let Some(first) = read_initial_byte(reader)? else {
        return Err(CodecError::Eof);
    };
    let mut header = [0u8; 9];
    header[0] = first;
    reader.read_exact(&mut header[1..])?;
    let kind = FrameType::from_code(header[0])?;
    let connection_id = u32::from_be_bytes([header[1], header[2], header[3], header[4]]);
    let payload_len = u32::from_be_bytes([header[5], header[6], header[7], header[8]]);
    validate_header(kind, connection_id, payload_len)?;
    let payload_len = usize::try_from(payload_len)
        .map_err(|_| CodecError::Invalid("payload length does not fit in memory".to_string()))?;
    let mut payload = vec![0u8; payload_len];
    reader.read_exact(&mut payload)?;
    Frame::new(kind, connection_id, payload)
}

pub fn write_frame(writer: &mut impl Write, frame: &Frame) -> Result<(), CodecError> {
    let payload_len = validate_frame(frame)?;
    let mut header = [0u8; 9];
    header[0] = frame.kind.code();
    header[1..5].copy_from_slice(&frame.connection_id.to_be_bytes());
    header[5..9].copy_from_slice(&payload_len.to_be_bytes());
    writer.write_all(&header)?;
    writer.write_all(&frame.payload)?;
    writer.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{self, Read};

    fn header(kind: u8, connection_id: u32, payload_len: u32) -> Vec<u8> {
        let mut bytes = vec![kind];
        bytes.extend_from_slice(&connection_id.to_be_bytes());
        bytes.extend_from_slice(&payload_len.to_be_bytes());
        bytes
    }

    fn encoded(frame: &Frame) -> Vec<u8> {
        let mut bytes = Vec::new();
        write_frame(&mut bytes, frame).unwrap();
        bytes
    }

    fn assert_invalid_bytes(bytes: &[u8]) {
        let mut input = bytes;
        assert!(matches!(
            read_frame(&mut input),
            Err(CodecError::Invalid(_))
        ));
    }

    fn assert_truncated(result: Result<Frame, CodecError>) {
        match result {
            Err(CodecError::Io(error)) => {
                assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
            }
            other => panic!("expected truncation error, got {other:?}"),
        }
    }

    struct OneByte<'a> {
        bytes: &'a [u8],
    }

    impl Read for OneByte<'_> {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            if buffer.is_empty() || self.bytes.is_empty() {
                return Ok(0);
            }
            buffer[0] = self.bytes[0];
            self.bytes = &self.bytes[1..];
            Ok(1)
        }
    }

    #[test]
    fn fixture_bytes_are_exact() {
        let mut output = Vec::new();
        write_magic(&mut output).unwrap();
        assert_eq!(output, b"DENRTE01".to_vec());

        assert_eq!(
            encoded(&Frame::open(1).unwrap()),
            vec![1, 0, 0, 0, 1, 0, 0, 0, 0]
        );
        assert_eq!(
            encoded(&Frame::data(0x0102_0304, vec![0xaa, 0xbb]).unwrap()),
            vec![2, 1, 2, 3, 4, 0, 0, 0, 2, 0xaa, 0xbb]
        );
        assert_eq!(
            encoded(&Frame::close(7).unwrap()),
            vec![3, 0, 0, 0, 7, 0, 0, 0, 0]
        );
        assert_eq!(
            encoded(&Frame::error(9, "bad").unwrap()),
            vec![4, 0, 0, 0, 9, 0, 0, 0, 3, 98, 97, 100]
        );
    }

    #[test]
    fn frame_type_codes_convert() {
        assert_eq!(FrameType::Open.code(), 1);
        assert_eq!(FrameType::Data.code(), 2);
        assert_eq!(FrameType::Close.code(), 3);
        assert_eq!(FrameType::Error.code(), 4);
        assert_eq!(u8::from(FrameType::Open), 1);
        assert_eq!(FrameType::from_code(1).unwrap(), FrameType::Open);
        assert_eq!(FrameType::from_code(2).unwrap(), FrameType::Data);
        assert_eq!(FrameType::from_code(3).unwrap(), FrameType::Close);
        assert_eq!(FrameType::from_code(4).unwrap(), FrameType::Error);
        assert_eq!(FrameType::try_from(4).unwrap(), FrameType::Error);
        assert!(matches!(
            FrameType::from_code(5),
            Err(CodecError::Invalid(_))
        ));
        assert_invalid_bytes(&header(5, 1, 0));
    }

    #[test]
    fn all_frame_types_roundtrip() {
        let frames = vec![
            Frame::open(1).unwrap(),
            Frame::data(2, vec![0, 1, 2, 255]).unwrap(),
            Frame::close(3).unwrap(),
            Frame::error(4, "failure").unwrap(),
        ];
        let mut wire = Vec::new();
        write_magic(&mut wire).unwrap();
        for frame in &frames {
            write_frame(&mut wire, frame).unwrap();
        }

        let mut input = &wire[..];
        read_magic(&mut input).unwrap();
        for expected in &frames {
            assert_eq!(&read_frame(&mut input).unwrap(), expected);
        }
        assert!(matches!(read_frame(&mut input), Err(CodecError::Eof)));
    }

    #[test]
    fn one_byte_reads_fragment_magic_and_frames() {
        let frame = Frame::data(0x1020_3040, vec![9, 8, 7]).unwrap();
        let mut wire = Vec::new();
        write_magic(&mut wire).unwrap();
        write_frame(&mut wire, &frame).unwrap();
        let mut reader = OneByte { bytes: &wire };

        read_magic(&mut reader).unwrap();
        assert_eq!(read_frame(&mut reader).unwrap(), frame);
        assert!(matches!(read_frame(&mut reader), Err(CodecError::Eof)));
    }

    #[test]
    fn clean_eof_is_distinct_from_truncation() {
        let mut empty = &[][..];
        assert!(matches!(read_frame(&mut empty), Err(CodecError::Eof)));
        let mut empty_magic = &[][..];
        assert!(matches!(read_magic(&mut empty_magic), Err(CodecError::Eof)));

        let short_header = [2, 0, 0];
        let mut input = &short_header[..];
        assert_truncated(read_frame(&mut input));

        let mut short_payload = header(2, 1, 3);
        short_payload.push(42);
        let mut input = &short_payload[..];
        assert_truncated(read_frame(&mut input));

        let short_magic = *b"DEN";
        let mut input = &short_magic[..];
        assert!(matches!(
            read_magic(&mut input),
            Err(CodecError::Io(error)) if error.kind() == io::ErrorKind::UnexpectedEof
        ));
    }

    #[test]
    fn constructors_reject_invalid_ids_and_lengths() {
        assert!(matches!(Frame::open(0), Err(CodecError::Invalid(_))));
        assert!(matches!(Frame::close(0), Err(CodecError::Invalid(_))));
        assert!(matches!(
            Frame::data(0, vec![1]),
            Err(CodecError::Invalid(_))
        ));
        assert!(matches!(Frame::error(0, "x"), Err(CodecError::Invalid(_))));
        assert!(matches!(
            Frame::data(1, Vec::<u8>::new()),
            Err(CodecError::Invalid(_))
        ));
        assert!(matches!(
            Frame::error(1, Vec::<u8>::new()),
            Err(CodecError::Invalid(_))
        ));
        assert!(matches!(
            Frame::new(FrameType::Open, 1, vec![1]),
            Err(CodecError::Invalid(_))
        ));
        assert!(matches!(
            Frame::new(FrameType::Close, 1, vec![1]),
            Err(CodecError::Invalid(_))
        ));
    }

    #[test]
    fn read_rejects_invalid_headers() {
        assert_invalid_bytes(&header(1, 0, 0));
        assert_invalid_bytes(&header(2, 0, 1));
        assert_invalid_bytes(&header(3, 0, 0));
        assert_invalid_bytes(&header(4, 0, 1));
        assert_invalid_bytes(&header(1, 1, 1));
        assert_invalid_bytes(&header(3, 1, 1));
        assert_invalid_bytes(&header(2, 1, 0));
        assert_invalid_bytes(&header(4, 1, 0));
    }

    #[test]
    fn oversized_payloads_are_rejected_before_reading() {
        assert!(matches!(
            Frame::data(1, vec![0; MAX_DATA_BYTES + 1]),
            Err(CodecError::Invalid(_))
        ));
        assert!(matches!(
            Frame::error(1, vec![b'x'; MAX_ERROR_BYTES + 1]),
            Err(CodecError::Invalid(_))
        ));
        assert_invalid_bytes(&header(2, 1, u32::MAX));
        assert_invalid_bytes(&header(4, 1, u32::MAX));
    }

    #[test]
    fn error_payload_must_be_utf8() {
        assert!(matches!(
            Frame::new(FrameType::Error, 1, vec![0xff]),
            Err(CodecError::Utf8(_))
        ));
        assert!(matches!(
            Frame::error(1, &[0xff][..]),
            Err(CodecError::Utf8(_))
        ));

        let mut wire = header(4, 1, 1);
        wire.push(0xff);
        let mut input = &wire[..];
        assert!(matches!(read_frame(&mut input), Err(CodecError::Utf8(_))));

        let frame = Frame {
            kind: FrameType::Error,
            connection_id: 1,
            payload: vec![0xff],
        };
        let mut output = Vec::new();
        assert!(matches!(
            write_frame(&mut output, &frame),
            Err(CodecError::Utf8(_))
        ));
        assert!(output.is_empty());
    }

    #[test]
    fn write_validates_before_writing() {
        let frames = vec![
            Frame {
                kind: FrameType::Open,
                connection_id: 0,
                payload: Vec::new(),
            },
            Frame {
                kind: FrameType::Data,
                connection_id: 1,
                payload: Vec::new(),
            },
            Frame {
                kind: FrameType::Open,
                connection_id: 1,
                payload: vec![1],
            },
            Frame {
                kind: FrameType::Close,
                connection_id: 1,
                payload: vec![1],
            },
            Frame {
                kind: FrameType::Data,
                connection_id: 1,
                payload: vec![0; MAX_DATA_BYTES + 1],
            },
            Frame {
                kind: FrameType::Error,
                connection_id: 1,
                payload: vec![b'x'; MAX_ERROR_BYTES + 1],
            },
        ];
        for frame in frames {
            let mut output = Vec::new();
            assert!(matches!(
                write_frame(&mut output, &frame),
                Err(CodecError::Invalid(_))
            ));
            assert!(output.is_empty());
        }
    }

    #[test]
    fn boundary_payloads_roundtrip() {
        let frames = vec![
            Frame::data(1, vec![7; MAX_DATA_BYTES]).unwrap(),
            Frame::error(2, vec![b'x'; MAX_ERROR_BYTES]).unwrap(),
        ];
        for frame in frames {
            let wire = encoded(&frame);
            let mut input = &wire[..];
            assert_eq!(read_frame(&mut input).unwrap(), frame);
        }
    }

    #[test]
    fn magic_mismatch_is_rejected() {
        let wrong = *b"DENRTE02";
        let mut input = &wrong[..];
        assert!(matches!(
            read_magic(&mut input),
            Err(CodecError::Invalid(_))
        ));
    }
}
