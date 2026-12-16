//! Chrome native messaging framing: a 4-byte native-endian length, then that
//! many bytes of UTF-8 JSON.

use std::io::{self, Read, Write};

/// Host → browser messages must stay under 1 MB.
pub const MAX_OUTGOING: usize = 1024 * 1024;
/// Browser → host messages may be up to 64 MiB.
pub const MAX_INCOMING: usize = 64 * 1024 * 1024;

/// Read one frame. `Ok(None)` means a clean EOF before any byte of a frame.
pub fn read_frame<R: Read>(r: &mut R) -> io::Result<Option<Vec<u8>>> {
    let mut len_buf = [0u8; 4];
    let mut got = 0;
    while got < len_buf.len() {
        match r.read(&mut len_buf[got..]) {
            Ok(0) if got == 0 => return Ok(None),
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "EOF inside a frame length",
                ));
            }
            Ok(n) => got += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    let len = u32::from_ne_bytes(len_buf) as usize;
    if len > MAX_INCOMING {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("frame of {len} bytes exceeds the 64 MiB limit"),
        ));
    }
    let mut buf = vec![0u8; len];
    r.read_exact(&mut buf)?;
    Ok(Some(buf))
}

/// Write one frame and flush.
pub fn write_frame<W: Write>(w: &mut W, msg: &[u8]) -> io::Result<()> {
    if msg.len() >= MAX_OUTGOING {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "message of {} bytes exceeds the 1 MB native messaging limit",
                msg.len()
            ),
        ));
    }
    let len = u32::try_from(msg.len()).expect("checked above");
    w.write_all(&len.to_ne_bytes())?;
    w.write_all(msg)?;
    w.flush()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn round_trip() {
        let mut buf = Vec::new();
        write_frame(&mut buf, br#"{"event":"hello"}"#).unwrap();
        write_frame(&mut buf, "{\"t\":\"é\"}".as_bytes()).unwrap();
        assert_eq!(&buf[..4], &17u32.to_ne_bytes());
        let mut r = Cursor::new(buf);
        assert_eq!(
            read_frame(&mut r).unwrap().unwrap(),
            br#"{"event":"hello"}"#
        );
        assert_eq!(
            read_frame(&mut r).unwrap().unwrap(),
            "{\"t\":\"é\"}".as_bytes()
        );
        assert!(read_frame(&mut r).unwrap().is_none());
    }

    #[test]
    fn truncated_frame_is_an_error() {
        let mut buf = Vec::new();
        write_frame(&mut buf, b"12345").unwrap();
        buf.truncate(6);
        assert!(read_frame(&mut Cursor::new(buf.clone())).is_err());
        assert!(read_frame(&mut Cursor::new(buf[..2].to_vec())).is_err());
    }

    #[test]
    fn oversized_outgoing_is_rejected() {
        let big = vec![b'x'; MAX_OUTGOING];
        let mut out = Vec::new();
        assert!(write_frame(&mut out, &big).is_err());
        assert!(out.is_empty());
    }

    #[test]
    fn oversized_incoming_is_rejected() {
        let len = (MAX_INCOMING as u32 + 1).to_ne_bytes();
        assert!(read_frame(&mut Cursor::new(len.to_vec())).is_err());
    }
}
