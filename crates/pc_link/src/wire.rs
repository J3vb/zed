//! Messages between the two PCs, inside the encrypted connection.

use std::{io, time::Duration};

use anyhow::{Context as _, Result, ensure};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use tokio::{
    io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _},
    time::timeout,
};

/// A message without a body, before the other PC is known.
const MAX_HEADER: usize = 4 * 1024;
pub(crate) const MAX_BODY: usize = 64 * 1024 * 1024;
const CHUNK: usize = 64 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(crate) enum Header {
    Ping,
    /// The other PC removed this one.
    Removed,
    /// The other PC takes over the role of this one, and this one its role.
    SwitchRoles,
    Request {
        id: u64,
        channel: String,
    },
    Response {
        id: u64,
        error: Option<String>,
    },
    /// From a newer version.
    #[serde(other)]
    Unknown,
}

#[derive(Debug)]
pub(crate) struct Frame {
    pub header: Header,
    pub body: Vec<u8>,
}

impl From<Header> for Frame {
    fn from(header: Header) -> Self {
        Self {
            header,
            body: Vec::new(),
        }
    }
}

/// Reads with a limit on the silence, not on the whole message, so a large one
/// may take its time.
pub(crate) async fn read_frame(
    stream: &mut (impl AsyncRead + Unpin),
    max_silence: Duration,
) -> Result<Frame> {
    let (header, body_length) = read_header(stream, max_silence, MAX_BODY).await?;
    let mut body = Vec::new();
    while body.len() < body_length {
        let start = body.len();
        body.resize(body_length.min(start + CHUNK), 0);
        let chunk = body.get_mut(start..).context("empty chunk")?;
        read_exact(stream, chunk, max_silence).await?;
    }
    Ok(Frame { header, body })
}

pub(crate) async fn write_frame(
    stream: &mut (impl AsyncWrite + Unpin),
    frame: &Frame,
    max_silence: Duration,
) -> Result<()> {
    write_header(stream, &frame.header, frame.body.len(), max_silence).await?;
    for chunk in frame.body.chunks(CHUNK) {
        timeout(max_silence, stream.write_all(chunk)).await??;
    }
    timeout(max_silence, stream.flush()).await??;
    Ok(())
}

pub(crate) async fn read_message<T: DeserializeOwned>(
    stream: &mut (impl AsyncRead + Unpin),
    max_silence: Duration,
) -> Result<T> {
    Ok(read_header(stream, max_silence, 0).await?.0)
}

pub(crate) async fn write_message(
    stream: &mut (impl AsyncWrite + Unpin),
    message: &impl Serialize,
    max_silence: Duration,
) -> Result<()> {
    write_header(stream, message, 0, max_silence).await?;
    timeout(max_silence, stream.flush()).await??;
    Ok(())
}

async fn read_header<T: DeserializeOwned>(
    stream: &mut (impl AsyncRead + Unpin),
    max_silence: Duration,
    max_body: usize,
) -> Result<(T, usize)> {
    let mut lengths = [0; 8];
    read_exact(stream, &mut lengths, max_silence).await?;
    let lengths = u64::from_be_bytes(lengths);
    let header_length = usize::try_from(lengths >> 32)?;
    let body_length = usize::try_from(lengths & u64::from(u32::MAX))?;
    ensure!(
        header_length <= MAX_HEADER && body_length <= max_body,
        "message too large"
    );
    let mut header = vec![0; header_length];
    read_exact(stream, &mut header, max_silence).await?;
    Ok((serde_json::from_slice(&header)?, body_length))
}

async fn write_header(
    stream: &mut (impl AsyncWrite + Unpin),
    header: &impl Serialize,
    body_length: usize,
    max_silence: Duration,
) -> Result<()> {
    let header = serde_json::to_vec(header)?;
    ensure!(
        header.len() <= MAX_HEADER && body_length <= MAX_BODY,
        "message too large"
    );
    let mut bytes = u32::try_from(header.len())?.to_be_bytes().to_vec();
    bytes.extend(u32::try_from(body_length)?.to_be_bytes());
    bytes.extend(header);
    timeout(max_silence, stream.write_all(&bytes)).await??;
    Ok(())
}

async fn read_exact(
    stream: &mut (impl AsyncRead + Unpin),
    mut buffer: &mut [u8],
    max_silence: Duration,
) -> Result<()> {
    while !buffer.is_empty() {
        let length = timeout(max_silence, stream.read(buffer))
            .await
            .context("the other PC is silent")??;
        if length == 0 {
            return Err(io::Error::from(io::ErrorKind::UnexpectedEof).into());
        }
        buffer = buffer.get_mut(length..).unwrap_or_default();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const WAIT: Duration = Duration::from_secs(5);

    #[tokio::test]
    async fn large_messages_arrive_whole() -> Result<()> {
        let (mut left, mut right) = tokio::io::duplex(1024);
        let body: Vec<u8> = (0..CHUNK * 2 + 7).map(|index| index as u8).collect();
        let header = Header::Request {
            id: 3,
            channel: "test".into(),
        };
        let sent = Frame {
            header: header.clone(),
            body: body.clone(),
        };
        let (written, read) = tokio::join!(
            write_frame(&mut left, &sent, WAIT),
            read_frame(&mut right, WAIT)
        );
        written?;
        let frame = read?;
        assert_eq!(frame.header, header);
        assert!(frame.body == body);
        Ok(())
    }

    #[tokio::test]
    async fn refuses_large_messages_before_reading_them() -> Result<()> {
        let (mut left, mut right) = tokio::io::duplex(1024);
        left.write_all(&[0, 0, 0, 2, 0, 0, 0, 1]).await?;
        assert!(read_message::<Header>(&mut right, WAIT).await.is_err());
        let (mut left, mut right) = tokio::io::duplex(1024);
        left.write_all(&[0, 1, 0, 0, 0, 0, 0, 0]).await?;
        assert!(read_frame(&mut right, WAIT).await.is_err());
        Ok(())
    }

    #[tokio::test]
    async fn skips_messages_from_a_newer_version() -> Result<()> {
        let (mut left, mut right) = tokio::io::duplex(1024);
        write_message(&mut left, &serde_json::json!({"type": "later"}), WAIT).await?;
        let frame = read_frame(&mut right, WAIT).await?;
        assert_eq!(frame.header, Header::Unknown);
        Ok(())
    }
}
