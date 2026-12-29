use anyhow::Result;
use std::{fmt, io::Read as _};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ProtocolMismatch {
    pub local: u16,
    pub remote: u16,
    pub update_local: bool,
}

impl fmt::Display for ProtocolMismatch {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let device = if self.update_local {
            "this device"
        } else {
            "the other device"
        };
        write!(
            formatter,
            "Incompatible protocol or missing required features (local v{}, remote v{}). Update {device}.",
            self.local, self.remote
        )
    }
}

impl std::error::Error for ProtocolMismatch {}

pub const PROTOCOL_VERSION: u16 = 2;
pub(super) const SESSION_CONSENT: u64 = 1;
const COMMAND_IDS: u64 = 1 << 1;
const FILTERED_FILES: u64 = 1 << 2;
pub(super) const CONDITIONAL_READS: u64 = 1 << 3;
pub(super) const FEATURES: u64 = SESSION_CONSENT | COMMAND_IDS | FILTERED_FILES | CONDITIONAL_READS;

#[derive(Clone, Copy)]
pub(super) struct Protocol {
    pub(super) version: u16,
    pub(super) supported: u64,
    pub(super) required: u64,
}

pub(super) const CURRENT: Protocol = Protocol {
    version: PROTOCOL_VERSION,
    supported: FEATURES,
    required: FEATURES,
};

impl Protocol {
    pub(super) fn encode(self) -> Vec<u8> {
        let mut bytes = self.version.to_be_bytes().to_vec();
        bytes.extend(self.supported.to_be_bytes());
        bytes.extend(self.required.to_be_bytes());
        bytes
    }

    pub(super) fn decode(mut bytes: &[u8]) -> Result<Self> {
        let mut version = [0; 2];
        let mut supported = [0; 8];
        let mut required = [0; 8];
        bytes.read_exact(&mut version)?;
        bytes.read_exact(&mut supported)?;
        bytes.read_exact(&mut required)?;
        Ok(Self {
            version: u16::from_be_bytes(version),
            supported: u64::from_be_bytes(supported),
            required: u64::from_be_bytes(required),
        })
    }

    pub(super) fn check(self, peer: Self) -> Result<()> {
        let update_local = if self.version != peer.version {
            self.version < peer.version
        } else if peer.required & !self.supported != 0 {
            true
        } else if self.required & !peer.supported != 0 {
            false
        } else {
            return Ok(());
        };
        Err(ProtocolMismatch {
            local: self.version,
            remote: peer.version,
            update_local,
        }
        .into())
    }
}
