//! JSON-RPC 2.0 framed as LSP frames it: `Content-Length: N\r\n\r\n` and N bytes of JSON.

use std::io::{BufRead, Write};

use serde_json::Value;

/// The next message, `Ok(None)` at a clean end of input. A frame whose body is not JSON is an
/// error the caller reports and survives; a header it cannot read ends the stream.
pub fn read(input: &mut impl BufRead) -> std::io::Result<Option<Result<Value, String>>> {
    let mut length: Option<usize> = None;
    let mut line = String::new();
    loop {
        line.clear();
        if input.read_line(&mut line)? == 0 {
            return Ok(None);
        }
        let l = line.trim_end_matches(['\r', '\n']);
        if l.is_empty() {
            if length.is_some() {
                break;
            }
            continue; // stray blank lines between frames
        }
        if let Some((name, value)) = l.split_once(':')
            && name.trim().eq_ignore_ascii_case("content-length")
        {
            length = value.trim().parse().ok();
        }
    }
    let Some(n) = length else { return Ok(None) };
    // A frame is a message a person typed into an editor, at most a few megabytes; anything
    // past 256 MiB is not one, and allocating it would be the server's failure, not the frame's.
    if n > 256 << 20 {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "frame too large"));
    }
    let mut body = vec![0u8; n];
    input.read_exact(&mut body)?;
    Ok(Some(serde_json::from_slice(&body).map_err(|e| e.to_string())))
}

/// Write one message.
pub fn write(out: &mut impl Write, msg: &Value) -> std::io::Result<()> {
    let body = serde_json::to_vec(msg).map_err(std::io::Error::other)?;
    write!(out, "Content-Length: {}\r\n\r\n", body.len())?;
    out.write_all(&body)?;
    out.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_round_trip() {
        let mut buf = Vec::new();
        write(&mut buf, &serde_json::json!({"jsonrpc": "2.0", "id": 1, "result": "é🧬"})).unwrap();
        write(&mut buf, &serde_json::json!({"jsonrpc": "2.0", "method": "exit"})).unwrap();
        let mut r = std::io::BufReader::new(&buf[..]);
        let a = read(&mut r).unwrap().unwrap().unwrap();
        assert_eq!(a["result"], "é🧬");
        let b = read(&mut r).unwrap().unwrap().unwrap();
        assert_eq!(b["method"], "exit");
        assert!(read(&mut r).unwrap().is_none());
    }

    #[test]
    fn a_bad_body_is_reported_and_the_stream_goes_on() {
        let raw = b"Content-Length: 3\r\n\r\n{x}Content-Type: x\r\nContent-Length: 2\r\n\r\n{}";
        let mut r = std::io::BufReader::new(&raw[..]);
        assert!(read(&mut r).unwrap().unwrap().is_err());
        assert_eq!(read(&mut r).unwrap().unwrap().unwrap(), serde_json::json!({}));
    }
}
