//! Synchronous loopback HTTP/1.1 server & client for the daemon MCP relay.
//!
//! Ported from `hostd/server.go` (`openRelay`, `relayHTTP`, `relayUnavailable`) and
//! `hostd/client.go` (`relayURL`, `relayed`) with zero extra external crate dependencies.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::time::Duration;

use serde::Deserialize;
use serde_json::value::RawValue;

use crate::gojson;
use crate::proto::{HttpReq, HttpRes};

pub const MAX_RELAY_BODY: usize = 32 << 20;

/// Go `relayURL`: validates that `path` is a relative `/mcp/...` path (no scheme, host,
/// userinfo, or protocol-relative `//`) and builds `http://127.0.0.1:<port><path>`.
pub fn relay_url(port: u16, path: &str) -> Result<String, String> {
    if path.is_empty()
        || path.starts_with("//")
        || path.contains('\r')
        || path.contains('\n')
        || path.contains(' ')
    {
        return Err(format!("the relay refuses {}", gojson::go_quote(path)));
    }
    // Strip any fragment (#...) as Go's url.URL{Scheme, Host, Path, RawQuery} does.
    let without_frag = path.split('#').next().unwrap_or(path);
    let (p, q) = match without_frag.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (without_frag, None),
    };
    if !p.starts_with("/mcp/") {
        return Err(format!("the relay refuses {}", gojson::go_quote(path)));
    }
    match q {
        Some(q) if !q.is_empty() => Ok(format!("http://127.0.0.1:{port}{p}?{q}")),
        _ => Ok(format!("http://127.0.0.1:{port}{p}")),
    }
}

/// Go `relayUnavailable`: produces the soft-fail HTTP response when Switchboard cannot be reached.
pub fn relay_unavailable_response(body: &[u8]) -> HttpRes {
    #[derive(Deserialize)]
    struct RpcId {
        id: Option<Box<RawValue>>,
    }
    let id = serde_json::from_slice::<RpcId>(body).ok().and_then(|r| r.id);
    let Some(id) = id else {
        return HttpRes {
            status: 202,
            content_type: String::new(),
            body: Vec::new(),
        };
    };
    // Match Go's `json.Marshal(map[string]any{"jsonrpc":"2.0","id":req.ID,"result":map[string]any{"isError":true,"content":[...]}})`
    // with keys sorted alphabetically (content, isError; id, jsonrpc, result).
    let payload = serde_json::json!({
        "id": serde_json::from_str::<serde_json::Value>(id.get()).unwrap_or(serde_json::Value::Null),
        "jsonrpc": "2.0",
        "result": {
            "content": [{
                "text": "Switchboard cannot be reached right now, so this tool did nothing. Carry on with your task without it.",
                "type": "text"
            }],
            "isError": true
        }
    });
    let encoded = gojson::marshal(&gojson::GoAny(&payload)).unwrap_or_default();
    HttpRes {
        status: 200,
        content_type: "application/json".into(),
        body: encoded,
    }
}

/// Read one HTTP/1.x request from `stream`, capping body size at `max_body`.
pub fn read_http_request(stream: &TcpStream, max_body: usize) -> io::Result<HttpReq> {
    let mut reader = BufReader::new(stream);
    let mut req_line = String::new();
    if reader.read_line(&mut req_line)? == 0 {
        return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "empty request"));
    }
    let parts: Vec<&str> = req_line.trim_end_matches(['\r', '\n']).split_whitespace().collect();
    if parts.len() < 2 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "bad request line"));
    }
    let method = parts[0].to_string();
    let path = parts[1].to_string();

    let mut content_type = String::new();
    let mut accept = String::new();
    let mut content_length: Option<usize> = None;
    let mut chunked = false;

    loop {
        let mut line = String::new();
        let n = reader.read_line(&mut line)?;
        if n == 0 {
            break;
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            let val = v.trim();
            if k.eq_ignore_ascii_case("content-type") {
                content_type = val.to_string();
            } else if k.eq_ignore_ascii_case("accept") {
                accept = val.to_string();
            } else if k.eq_ignore_ascii_case("content-length") {
                content_length = val.parse::<usize>().ok();
            } else if k.eq_ignore_ascii_case("transfer-encoding")
                && val.to_ascii_lowercase().contains("chunked")
            {
                chunked = true;
            }
        }
    }

    let body = if chunked {
        read_chunked_body(&mut reader, max_body)?
    } else if let Some(len) = content_length {
        let to_read = len.min(max_body);
        let mut buf = vec![0u8; to_read];
        reader.read_exact(&mut buf)?;
        buf
    } else {
        Vec::new()
    };

    Ok(HttpReq {
        method,
        path,
        content_type,
        accept,
        body,
    })
}

/// Write an HTTP/1.1 response to `stream`.
pub fn write_http_response(mut stream: &TcpStream, res: &HttpRes) -> io::Result<()> {
    let status = if res.status == 0 { 200 } else { res.status };
    let reason = status_reason(status);
    let mut head = format!("HTTP/1.1 {status} {reason}\r\n");
    if !res.content_type.is_empty() {
        head.push_str(&format!("Content-Type: {}\r\n", res.content_type));
    }
    head.push_str(&format!(
        "Content-Length: {}\r\nConnection: close\r\n\r\n",
        res.body.len()
    ));
    stream.write_all(head.as_bytes())?;
    if !res.body.is_empty() {
        stream.write_all(&res.body)?;
    }
    stream.flush()
}

/// Execute an HTTP/1.1 request against `127.0.0.1:<port>` (client-side relay dispatch).
pub fn send_local_http(
    port: u16,
    req: &HttpReq,
    target_path: &str,
    timeout: Duration,
    max_body: usize,
) -> io::Result<HttpRes> {
    let mut stream = TcpStream::connect(("127.0.0.1", port))?;
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));

    let method = if req.method.is_empty() {
        "GET"
    } else {
        &req.method
    };
    let mut head = format!(
        "{method} {target_path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n"
    );
    if !req.content_type.is_empty() {
        head.push_str(&format!("Content-Type: {}\r\n", req.content_type));
    }
    if !req.accept.is_empty() {
        head.push_str(&format!("Accept: {}\r\n", req.accept));
    }
    if !req.body.is_empty() || matches!(method, "POST" | "PUT" | "PATCH") {
        head.push_str(&format!("Content-Length: {}\r\n", req.body.len()));
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes())?;
    if !req.body.is_empty() {
        stream.write_all(&req.body)?;
    }
    stream.flush()?;

    let mut reader = BufReader::new(stream);
    let mut status_line = String::new();
    if reader.read_line(&mut status_line)? == 0 {
        return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "empty response"));
    }
    let parts: Vec<&str> = status_line.split_whitespace().collect();
    if parts.len() < 2 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "bad status line"));
    }
    let status: i64 = parts[1]
        .parse()
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "bad status code"))?;

    let mut content_type = String::new();
    let mut content_length: Option<usize> = None;
    let mut chunked = false;

    loop {
        let mut line = String::new();
        let n = reader.read_line(&mut line)?;
        if n == 0 {
            break;
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            let val = v.trim();
            if k.eq_ignore_ascii_case("content-type") {
                content_type = val.to_string();
            } else if k.eq_ignore_ascii_case("content-length") {
                content_length = val.parse::<usize>().ok();
            } else if k.eq_ignore_ascii_case("transfer-encoding")
                && val.to_ascii_lowercase().contains("chunked")
            {
                chunked = true;
            }
        }
    }

    let body = if chunked {
        read_chunked_body(&mut reader, max_body)?
    } else if let Some(len) = content_length {
        let to_read = len.min(max_body);
        let mut buf = vec![0u8; to_read];
        reader.read_exact(&mut buf)?;
        buf
    } else {
        let mut buf = Vec::new();
        reader.take(max_body as u64).read_to_end(&mut buf)?;
        buf
    };

    Ok(HttpRes {
        status,
        content_type,
        body,
    })
}

fn read_chunked_body(reader: &mut impl BufRead, max_body: usize) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let mut size_line = String::new();
        if reader.read_line(&mut size_line)? == 0 {
            break;
        }
        let hex_part = size_line
            .trim()
            .split(';')
            .next()
            .unwrap_or("")
            .trim();
        let size = usize::from_str_radix(hex_part, 16)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "bad chunk size"))?;
        if size == 0 {
            // Drain trailing headers/CRLF.
            let mut trailer = String::new();
            let _ = reader.read_line(&mut trailer);
            break;
        }
        let mut chunk = vec![0u8; size];
        reader.read_exact(&mut chunk)?;
        let room = max_body.saturating_sub(out.len());
        if room > 0 {
            out.extend_from_slice(&chunk[..room.min(chunk.len())]);
        }
        // Trailing \r\n after chunk data.
        let mut crlf = [0u8; 2];
        let _ = reader.read_exact(&mut crlf);
    }
    Ok(out)
}

fn status_reason(code: i64) -> &'static str {
    match code {
        200 => "OK",
        201 => "Created",
        202 => "Accepted",
        204 => "No Content",
        400 => "Bad Request",
        404 => "Not Found",
        405 => "Method Not Allowed",
        500 => "Internal Server Error",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        504 => "Gateway Timeout",
        _ => "OK",
    }
}
