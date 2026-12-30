//! The desktop asks "who is there?" on the home network and the laptop answers.
//! Nothing in an answer is trusted: the TLS handshake proves which PC it is.

use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4},
    time::Duration,
};

use anyhow::Result;
use serde::{Deserialize, Serialize};
use sysinfo::Networks;
use tokio::{net::UdpSocket, time::Instant};

use crate::{PcId, PcKind, clean_name};

const QUESTION: &[u8] = b"zed-my-pcs/1 find";
const ANSWER_PREFIX: &[u8] = b"zed-my-pcs/1 here ";
const MAX_ANSWER: usize = 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FoundPc {
    pub id: PcId,
    pub name: String,
    pub kind: PcKind,
    pub address: SocketAddrV4,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Answer {
    pub id: PcId,
    pub name: String,
    pub kind: PcKind,
    pub port: u16,
}

/// Home networks use private addresses. In tests both PCs are on this machine.
pub(crate) fn is_home_address(address: Ipv4Addr) -> bool {
    address.is_private() || (cfg!(test) && address.is_loopback())
}

pub(crate) async fn answer_questions(socket: UdpSocket, answer: Answer) -> Result<()> {
    let mut reply = ANSWER_PREFIX.to_vec();
    reply.extend(serde_json::to_vec(&answer)?);
    let mut buffer = [0; 64];
    loop {
        // Windows reports an earlier reply that could not be delivered as an error here.
        let Ok((length, address)) = socket.recv_from(&mut buffer).await else {
            tokio::time::sleep(Duration::from_millis(50)).await;
            continue;
        };
        let is_home = matches!(address, SocketAddr::V4(address) if is_home_address(*address.ip()));
        if is_home
            && buffer.get(..length) == Some(QUESTION)
            && let Err(error) = socket.send_to(&reply, address).await
        {
            log::debug!("my pcs: could not answer: {error}");
        }
    }
}

/// Asks every home network this PC is on, plus the addresses in `also`.
pub(crate) async fn find(
    port: u16,
    also: &[Ipv4Addr],
    wait: Duration,
    wanted: Option<&PcId>,
) -> Result<Vec<FoundPc>> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).await?;
    socket.set_broadcast(true)?;
    let mut targets = broadcast_addresses();
    targets.extend(also);
    for target in targets {
        // One unreachable network, such as a VPN, must not stop the others.
        if let Err(error) = socket.send_to(QUESTION, (target, port)).await {
            log::debug!("my pcs: could not ask {target}: {error}");
        }
    }

    let mut found: Vec<FoundPc> = Vec::new();
    let deadline = Instant::now() + wait;
    let mut buffer = [0; MAX_ANSWER];
    while let Ok(received) = tokio::time::timeout_at(deadline, socket.recv_from(&mut buffer)).await
    {
        let Ok((length, SocketAddr::V4(address))) = received else {
            tokio::time::sleep(Duration::from_millis(50)).await;
            continue;
        };
        let Some(pc) = buffer
            .get(..length)
            .and_then(|bytes| parse_answer(bytes, address))
        else {
            continue;
        };
        let is_wanted = wanted == Some(&pc.id);
        if (is_wanted || wanted.is_none()) && !found.iter().any(|other| other.id == pc.id) {
            found.push(pc);
        }
        if is_wanted {
            break;
        }
    }
    found.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.id.cmp(&b.id)));
    Ok(found)
}

fn parse_answer(bytes: &[u8], address: SocketAddrV4) -> Option<FoundPc> {
    let answer: Answer = serde_json::from_slice(bytes.strip_prefix(ANSWER_PREFIX)?).ok()?;
    let is_id = answer.id.len() == 64
        && answer
            .id
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'));
    (is_id && is_home_address(*address.ip())).then(|| FoundPc {
        id: answer.id,
        name: clean_name(&answer.name),
        kind: answer.kind,
        address: SocketAddrV4::new(*address.ip(), answer.port),
    })
}

fn broadcast_addresses() -> Vec<Ipv4Addr> {
    let mut addresses: Vec<_> = Networks::new_with_refreshed_list()
        .values()
        .flat_map(|network| network.ip_networks())
        .filter_map(|network| match network.addr {
            IpAddr::V4(address) => broadcast_address(address, network.prefix),
            IpAddr::V6(_) => None,
        })
        .collect();
    addresses.sort();
    addresses.dedup();
    addresses
}

fn broadcast_address(address: Ipv4Addr, prefix: u8) -> Option<Ipv4Addr> {
    let host_bits = u32::MAX.checked_shr(prefix.into()).unwrap_or(0);
    (address.is_private() && host_bits > 1).then(|| Ipv4Addr::from(u32::from(address) | host_bits))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asks_the_whole_home_network_only() {
        let broadcast = |address: [u8; 4], prefix| broadcast_address(address.into(), prefix);
        assert_eq!(
            broadcast([192, 168, 1, 20], 24),
            Some(Ipv4Addr::new(192, 168, 1, 255))
        );
        assert_eq!(
            broadcast([10, 0, 5, 1], 16),
            Some(Ipv4Addr::new(10, 0, 255, 255))
        );
        assert_eq!(broadcast([192, 168, 1, 20], 32), None);
        assert_eq!(broadcast([127, 0, 0, 1], 8), None);
        assert_eq!(broadcast([8, 8, 8, 8], 24), None);
    }

    #[test]
    fn ignores_answers_that_are_not_from_a_home_pc() {
        let home = SocketAddrV4::new(Ipv4Addr::new(192, 168, 1, 9), 5);
        let answer = |id: &str| {
            let mut bytes = ANSWER_PREFIX.to_vec();
            bytes.extend(
                serde_json::json!({"id": id, "name": "Test\u{202e}\n", "kind": "laptop", "port": 7})
                    .to_string()
                    .into_bytes(),
            );
            bytes
        };
        let id = "ab".repeat(32);
        let found = parse_answer(&answer(&id), home).expect("valid answer");
        assert_eq!(found.name, "Test");
        assert_eq!(found.address.port(), 7);
        assert_eq!(
            parse_answer(
                &answer(&id),
                SocketAddrV4::new(Ipv4Addr::new(8, 8, 8, 8), 5)
            ),
            None
        );
        assert_eq!(parse_answer(&answer("short"), home), None);
        assert_eq!(parse_answer(b"something else", home), None);
    }
}
