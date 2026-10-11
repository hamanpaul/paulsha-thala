use std::io::{self, BufRead, BufReader, Write};
use std::thread;
use std::time::{Duration, Instant};

use thala_domain::projection::{
    MonitorCursor, MonitorProtocolVersion, MonitorQuery, MonitorReply, MonitorRequest,
    NotificationRecord,
};

const PROTOCOL: MonitorProtocolVersion = MonitorProtocolVersion(1);
const MAX_JSON_LINE: usize = 4 * 1024 * 1024;
const CLIENT_REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
const IO_POLL_INTERVAL: Duration = Duration::from_millis(10);

/// Send one versioned monitor request and receive its single reply.
pub fn request(endpoint: &str, request: &MonitorRequest) -> io::Result<MonitorReply> {
    let deadline = Instant::now() + CLIENT_REQUEST_TIMEOUT;
    let mut stream = connect(endpoint)?;
    write_request(&mut stream, request, deadline)?;
    let mut reader = BufReader::new(stream);
    read_reply_until(&mut reader, Some(deadline))?.ok_or_else(|| {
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
    let deadline = Instant::now() + CLIENT_REQUEST_TIMEOUT;
    write_request(
        &mut stream,
        &MonitorRequest {
            protocol: PROTOCOL,
            query: MonitorQuery::Subscribe { after },
        },
        deadline,
    )?;
    let mut reader = BufReader::new(stream);
    while let Some(reply) = read_reply_until(&mut reader, None)? {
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

fn write_request(
    stream: &mut impl Write,
    request: &MonitorRequest,
    deadline: Instant,
) -> io::Result<()> {
    let mut bytes = serde_json::to_vec(request).map_err(io::Error::other)?;
    if bytes.len().saturating_add(1) > MAX_JSON_LINE {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "monitor request exceeds 4 MiB",
        ));
    }
    bytes.push(b'\n');
    write_all_until(stream, &bytes, deadline)?;
    loop {
        match stream.flush() {
            Ok(()) => return Ok(()),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                wait_until(deadline)?;
            }
            Err(error) => return Err(error),
        }
    }
}

fn write_all_until(stream: &mut impl Write, mut bytes: &[u8], deadline: Instant) -> io::Result<()> {
    while !bytes.is_empty() {
        match stream.write(bytes) {
            Ok(0) => return Err(io::Error::from(io::ErrorKind::WriteZero)),
            Ok(written) => bytes = &bytes[written..],
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => wait_until(deadline)?,
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

fn wait_until(deadline: Instant) -> io::Result<()> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "monitor client request deadline",
        ));
    }
    thread::sleep(IO_POLL_INTERVAL.min(remaining));
    Ok(())
}

fn read_reply_until(
    reader: &mut impl BufRead,
    deadline: Option<Instant>,
) -> io::Result<Option<MonitorReply>> {
    let mut line = Vec::new();
    loop {
        let available = match reader.fill_buf() {
            Ok(available) => available,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                if let Some(deadline) = deadline {
                    wait_until(deadline)?;
                } else {
                    thread::sleep(IO_POLL_INTERVAL);
                }
                continue;
            }
            Err(error) => return Err(error),
        };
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
fn connect(endpoint: &str) -> io::Result<crate::monitor::windows::PipeStream> {
    crate::monitor::windows::connect(endpoint)
}
