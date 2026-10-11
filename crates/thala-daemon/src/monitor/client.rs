use std::io::{self, BufRead, BufReader, Write};

use thala_domain::projection::{
    MonitorCursor, MonitorProtocolVersion, MonitorQuery, MonitorReply, MonitorRequest,
    NotificationRecord,
};

const PROTOCOL: MonitorProtocolVersion = MonitorProtocolVersion(1);
const MAX_JSON_LINE: usize = 4 * 1024 * 1024;

/// Send one versioned monitor request and receive its single reply.
pub fn request(endpoint: &str, request: &MonitorRequest) -> io::Result<MonitorReply> {
    let mut stream = connect(endpoint)?;
    write_request(&mut stream, request)?;
    let mut reader = BufReader::new(stream);
    read_reply(&mut reader)?.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "monitor closed without a reply",
        )
    })
}

/// Replay a cursor and then receive live events until the callback returns false.
pub fn subscribe(
    endpoint: &str,
    after: MonitorCursor,
    mut on_event: impl FnMut(NotificationRecord) -> bool,
) -> io::Result<()> {
    let mut stream = connect(endpoint)?;
    write_request(
        &mut stream,
        &MonitorRequest {
            protocol: PROTOCOL,
            query: MonitorQuery::Subscribe { after },
        },
    )?;
    let mut reader = BufReader::new(stream);
    while let Some(reply) = read_reply(&mut reader)? {
        match reply {
            MonitorReply::Event(event) => {
                if !on_event(event) {
                    return Ok(());
                }
            }
            MonitorReply::Error(error) => {
                return Err(io::Error::other(format!("monitor error: {error:?}")))
            }
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "unexpected monitor subscription reply",
                ))
            }
        }
    }
    Ok(())
}

/// Open and close the endpoint to wake a blocking listener during shutdown.
pub fn wake(endpoint: &str) -> io::Result<()> {
    drop(connect(endpoint)?);
    Ok(())
}

fn write_request(stream: &mut impl Write, request: &MonitorRequest) -> io::Result<()> {
    serde_json::to_writer(&mut *stream, request).map_err(io::Error::other)?;
    stream.write_all(b"\n")?;
    stream.flush()
}

fn read_reply(reader: &mut impl BufRead) -> io::Result<Option<MonitorReply>> {
    let mut line = Vec::new();
    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            return if line.is_empty() {
                Ok(None)
            } else {
                serde_json::from_slice(&line)
                    .map(Some)
                    .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
            };
        }
        let consumed = available
            .iter()
            .position(|byte| *byte == b'\n')
            .map_or(available.len(), |index| index + 1);
        if line.len().saturating_add(consumed) > MAX_JSON_LINE {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "monitor reply exceeds 4 MiB",
            ));
        }
        let has_newline = available[consumed - 1] == b'\n';
        line.extend_from_slice(&available[..consumed]);
        reader.consume(consumed);
        if has_newline {
            return serde_json::from_slice(&line)
                .map(Some)
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error));
        }
    }
}

#[cfg(unix)]
fn connect(endpoint: &str) -> io::Result<std::os::unix::net::UnixStream> {
    crate::monitor::unix::connect(endpoint)
}

#[cfg(windows)]
fn connect(endpoint: &str) -> io::Result<std::fs::File> {
    crate::monitor::windows::connect(endpoint)
}
