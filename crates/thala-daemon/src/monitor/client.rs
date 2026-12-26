use std::io::{self, BufRead, BufReader, Write};
use std::thread;
use std::time::{Duration, Instant};

use thala_domain::projection::{
    MonitorCursor, MonitorProtocolVersion, MonitorQuery, MonitorReply, MonitorRequest,
    NotificationRecord,
};

const PROTOCOL: MonitorProtocolVersion = MonitorProtocolVersion(3);
const MAX_JSON_LINE: usize = 4 * 1024 * 1024;
const CLIENT_REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
const IO_POLL_INTERVAL: Duration = Duration::from_millis(10);
const RETRY_INTERVAL: Duration = Duration::from_millis(100);

/// Send one versioned monitor request and receive its single reply.
pub fn request(endpoint: &str, request: &MonitorRequest) -> io::Result<MonitorReply> {
    let deadline = Instant::now() + CLIENT_REQUEST_TIMEOUT;
    loop {
        match request_once(endpoint, request, deadline) {
            Err(error) if is_transient_disconnect(&error) && Instant::now() < deadline => {
                wait_before_retry(deadline)?;
            }
            result => return result,
        }
    }
}

/// Replay a cursor and then receive live events until the callback returns false.
pub fn subscribe(
    endpoint: &str,
    after: MonitorCursor,
    mut on_event: impl FnMut(NotificationRecord) -> bool,
) -> io::Result<()> {
    let mut cursor = after;
    let mut retry_deadline = Instant::now() + CLIENT_REQUEST_TIMEOUT;
    loop {
        match subscribe_once(endpoint, cursor, &mut on_event, retry_deadline) {
            Ok(None) => return Ok(()),
            Ok(Some((next_cursor, delivered_event, connection_duration))) => {
                cursor = next_cursor;
                if delivered_event || connection_duration >= CLIENT_REQUEST_TIMEOUT {
                    retry_deadline = Instant::now() + CLIENT_REQUEST_TIMEOUT;
                }
                if Instant::now() >= retry_deadline {
                    return Err(request_deadline_error());
                }
                wait_before_retry(retry_deadline)?;
            }
            Err(error) if is_transient_disconnect(&error) => {
                if Instant::now() >= retry_deadline {
                    return Err(request_deadline_error());
                }
                wait_before_retry(retry_deadline)?;
            }
            Err(error) => return Err(error),
        }
    }
}

fn request_once(
    endpoint: &str,
    request: &MonitorRequest,
    deadline: Instant,
) -> io::Result<MonitorReply> {
    let mut stream = connect_until(endpoint, deadline)?;
    write_request(&mut stream, request, deadline)?;
    let mut reader = BufReader::new(stream);
    read_reply_until(&mut reader, Some(deadline))?.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "monitor closed without a reply",
        )
    })
}

fn subscribe_once(
    endpoint: &str,
    cursor: MonitorCursor,
    on_event: &mut impl FnMut(NotificationRecord) -> bool,
    deadline: Instant,
) -> io::Result<Option<(MonitorCursor, bool, Duration)>> {
    let mut stream = connect_until(endpoint, deadline)?;
    write_request(
        &mut stream,
        &MonitorRequest {
            protocol: PROTOCOL,
            query: MonitorQuery::Subscribe { after: cursor },
        },
        deadline,
    )?;
    #[cfg(windows)]
    crate::monitor::windows::clear_client_deadline(&mut stream);
    let mut reader = BufReader::new(stream);
    let mut cursor = cursor;
    let connected_at = Instant::now();
    let mut delivered_event = false;
    loop {
        let reply = match read_reply_until(&mut reader, None) {
            Ok(Some(reply)) => reply,
            Ok(None) => return Ok(Some((cursor, delivered_event, connected_at.elapsed()))),
            Err(error) if is_transient_disconnect(&error) => {
                return Ok(Some((cursor, delivered_event, connected_at.elapsed())))
            }
            Err(error) => return Err(error),
        };
        match reply {
            MonitorReply::Event(event) => {
                let delivered_cursor = event.cursor;
                if !on_event(event) {
                    return Ok(None);
                }
                cursor = delivered_cursor;
                delivered_event = true;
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

fn poll_timeout(deadline: Instant) -> io::Result<Duration> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err(request_deadline_error());
    }
    Ok(IO_POLL_INTERVAL.min(remaining))
}

fn wait_until(deadline: Instant) -> io::Result<()> {
    thread::sleep(poll_timeout(deadline)?);
    Ok(())
}

fn wait_before_retry(deadline: Instant) -> io::Result<()> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err(request_deadline_error());
    }
    thread::sleep(RETRY_INTERVAL.min(remaining));
    if Instant::now() >= deadline {
        Err(request_deadline_error())
    } else {
        Ok(())
    }
}

fn request_deadline_error() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "monitor client request deadline")
}

fn is_transient_disconnect(error: &io::Error) -> bool {
    if matches!(
        error.kind(),
        io::ErrorKind::UnexpectedEof
            | io::ErrorKind::ConnectionReset
            | io::ErrorKind::ConnectionAborted
            | io::ErrorKind::BrokenPipe
            | io::ErrorKind::NotConnected
    ) {
        return true;
    }
    #[cfg(windows)]
    {
        crate::platform::windows_pipe::is_client_disconnected(error)
    }
    #[cfg(not(windows))]
    {
        false
    }
}

#[cfg(unix)]
type ClientStream = std::os::unix::net::UnixStream;
#[cfg(windows)]
type ClientStream = crate::monitor::windows::PipeStream;

fn read_reply_until(
    reader: &mut BufReader<ClientStream>,
    deadline: Option<Instant>,
) -> io::Result<Option<MonitorReply>> {
    let mut line = Vec::new();
    loop {
        let available = match reader.fill_buf() {
            Ok(available) => available,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                let timeout = match deadline {
                    Some(deadline) => poll_timeout(deadline)?,
                    None => IO_POLL_INTERVAL,
                };
                #[cfg(target_os = "linux")]
                super::unix::wait_readable(reader.get_ref(), timeout);
                #[cfg(not(target_os = "linux"))]
                thread::sleep(timeout);
                continue;
            }
            Err(error) => return Err(error),
        };
        if available.is_empty() {
            return if line.is_empty() {
                Ok(None)
            } else {
                Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "monitor closed during a reply line",
                ))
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

#[cfg(unix)]
fn connect_until(endpoint: &str, _deadline: Instant) -> io::Result<std::os::unix::net::UnixStream> {
    connect(endpoint)
}

#[cfg(windows)]
fn connect_until(
    endpoint: &str,
    deadline: Instant,
) -> io::Result<crate::monitor::windows::PipeStream> {
    crate::monitor::windows::connect_until(endpoint, deadline)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn m4_monitor_client_uses_protocol_two() {
        assert_eq!(PROTOCOL, MonitorProtocolVersion(3));
    }
}
