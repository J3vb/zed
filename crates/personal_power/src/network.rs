use anyhow::{Context, Result, ensure};
use std::{net::Ipv4Addr, ptr, slice};
use windows::{
    Win32::{
        Foundation::{FILETIME, RPC_E_CHANGED_MODE},
        NetworkManagement::{
            IpHelper::{
                FreeMibTable, GetIfEntry2, GetUnicastIpAddressTable, MIB_IF_ROW2,
                MIB_UNICASTIPADDRESS_ROW,
            },
            Ndis::IfOperStatusUp,
        },
        Networking::{
            NetworkListManager::{
                INetworkListManager, NLM_CONNECTIVITY_IPV4_INTERNET,
                NLM_CONNECTIVITY_IPV4_LOCALNETWORK, NLM_CONNECTIVITY_IPV4_SUBNET,
                NLM_NETWORK_CATEGORY, NLM_NETWORK_CATEGORY_PRIVATE, NetworkListManager,
            },
            WinSock::{AF_INET, IpDadStatePreferred},
        },
        System::Com::{
            CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
        },
    },
    core::GUID,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PrivateNetwork {
    binding: Binding,
    profile: GUID,
    connection: GUID,
    connected_at: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Binding {
    address: Ipv4Addr,
    adapter: GUID,
    prefix: u8,
    created: i64,
}

pub(super) fn validate(address: Ipv4Addr) -> Result<PrivateNetwork> {
    let binding = local_binding(address)?;
    let initialized = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    // A GPUI thread may already be in a single-threaded apartment owned by the application.
    if initialized != RPC_E_CHANGED_MODE {
        initialized
            .ok()
            .context("Cannot initialize Windows networking")?;
    }
    let network = private_profile(binding);
    if initialized.is_ok() {
        unsafe { CoUninitialize() };
    }
    let network = network.context("Cannot verify a private Windows network")?;
    // Network List Manager and the IP table are separate snapshots. Reject a concurrent reassignment.
    ensure!(
        local_binding(address)? == binding,
        "The local network changed during validation"
    );
    Ok(network)
}

fn local_binding(address: Ipv4Addr) -> Result<Binding> {
    let mut table = ptr::null_mut();
    unsafe { GetUnicastIpAddressTable(AF_INET, &mut table) }
        .ok()
        .context("Cannot read local IPv4 addresses")?;
    ensure!(!table.is_null(), "Missing Windows IPv4 address table");
    // The Windows table has a variable-length trailing array with NumEntries aligned rows.
    let rows = unsafe {
        slice::from_raw_parts(
            (&raw const (*table).Table).cast::<MIB_UNICASTIPADDRESS_ROW>(),
            (*table).NumEntries as usize,
        )
    };
    let row = preferred_address(rows, address);
    unsafe { FreeMibTable(table.cast()) };
    let row = row?;
    let mut interface = MIB_IF_ROW2 {
        InterfaceLuid: row.InterfaceLuid,
        ..Default::default()
    };
    unsafe { GetIfEntry2(&mut interface) }
        .ok()
        .context("Cannot read the selected network adapter")?;
    ensure!(
        interface.OperStatus == IfOperStatusUp && interface.InterfaceGuid != GUID::zeroed(),
        "The selected network adapter is unavailable"
    );
    Ok(Binding {
        address,
        adapter: interface.InterfaceGuid,
        prefix: row.OnLinkPrefixLength,
        created: row.CreationTimeStamp,
    })
}

fn preferred_address(
    rows: &[MIB_UNICASTIPADDRESS_ROW],
    address: Ipv4Addr,
) -> Result<MIB_UNICASTIPADDRESS_ROW> {
    let mut matches = rows.iter().filter(|row| unsafe {
        row.Address.si_family == AF_INET
            && row.Address.Ipv4.sin_addr.S_un.S_addr.to_ne_bytes() == address.octets()
    });
    let row = matches
        .next()
        .context("The selected IPv4 address is not assigned locally")?;
    ensure!(
        matches.next().is_none(),
        "Multiple adapters have the selected IPv4 address"
    );
    ensure!(
        row.DadState == IpDadStatePreferred
            && !row.SkipAsSource
            && row.ValidLifetime > 0
            && row.OnLinkPrefixLength <= 32,
        "The selected IPv4 address is not ready to use"
    );
    Ok(*row)
}

fn private_profile(binding: Binding) -> Result<PrivateNetwork> {
    let manager: INetworkListManager =
        unsafe { CoCreateInstance(&NetworkListManager, None, CLSCTX_ALL) }?;
    let connections = unsafe { manager.GetNetworkConnections() }?;
    let mut selected = None;
    loop {
        let mut connection = None;
        let mut fetched = 0;
        unsafe { connections.Next(slice::from_mut(&mut connection), Some(&mut fetched)) }?;
        if fetched == 0 {
            break;
        }
        let connection = connection.context("Missing Windows network connection")?;
        if unsafe { connection.GetAdapterId() }? != binding.adapter {
            continue;
        }
        // Windows can return more than one profile for an adapter. Never pick an arbitrary one.
        ensure!(
            selected.is_none(),
            "Multiple network profiles use the selected adapter"
        );
        let profile = unsafe { connection.GetNetwork() }?;
        let connectivity = unsafe { connection.GetConnectivity() }?;
        let category = unsafe { profile.GetCategory() }?;
        // A reconnect can reuse the same profile, adapter and static IPv4 address.
        let mut created = FILETIME::default();
        let mut connected = FILETIME::default();
        unsafe {
            profile.GetTimeCreatedAndConnected(
                &mut created.dwLowDateTime,
                &mut created.dwHighDateTime,
                &mut connected.dwLowDateTime,
                &mut connected.dwHighDateTime,
            )
        }?;
        let connected_at =
            (u64::from(connected.dwHighDateTime) << 32) | u64::from(connected.dwLowDateTime);
        let profile = unsafe { profile.GetNetworkId() }?;
        let connection = unsafe { connection.GetConnectionId() }?;
        selected = Some(validate_profile(
            binding,
            connectivity.0,
            category,
            profile,
            connection,
            connected_at,
        )?);
    }
    selected.context("No network profile matches the selected IPv4 address")
}

fn validate_profile(
    binding: Binding,
    connectivity: i32,
    category: NLM_NETWORK_CATEGORY,
    profile: GUID,
    connection: GUID,
    connected_at: u64,
) -> Result<PrivateNetwork> {
    let ipv4 = NLM_CONNECTIVITY_IPV4_SUBNET.0
        | NLM_CONNECTIVITY_IPV4_LOCALNETWORK.0
        | NLM_CONNECTIVITY_IPV4_INTERNET.0;
    ensure!(
        connectivity & ipv4 != 0,
        "The selected adapter has no active IPv4 network"
    );
    ensure!(
        category == NLM_NETWORK_CATEGORY_PRIVATE,
        "Windows must classify the selected network as private"
    );
    ensure!(
        profile != GUID::zeroed() && connection != GUID::zeroed(),
        "Incomplete Windows network identity"
    );
    Ok(PrivateNetwork {
        binding,
        profile,
        connection,
        connected_at,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Networking::{
        NetworkListManager::{
            NLM_CONNECTIVITY_IPV4_NOTRAFFIC, NLM_CONNECTIVITY_IPV6_INTERNET,
            NLM_NETWORK_CATEGORY_DOMAIN_AUTHENTICATED, NLM_NETWORK_CATEGORY_PUBLIC,
        },
        WinSock::{IN_ADDR, IN_ADDR_0, IpDadStateTentative, SOCKADDR_IN, SOCKADDR_INET},
    };

    const ADDRESS: Ipv4Addr = Ipv4Addr::new(192, 168, 0, 3);

    #[test]
    fn address_must_be_unique_assigned_and_usable() {
        let row = MIB_UNICASTIPADDRESS_ROW {
            Address: SOCKADDR_INET {
                Ipv4: SOCKADDR_IN {
                    sin_family: AF_INET,
                    sin_addr: IN_ADDR {
                        S_un: IN_ADDR_0 {
                            S_addr: u32::from_ne_bytes(ADDRESS.octets()),
                        },
                    },
                    ..Default::default()
                },
            },
            DadState: IpDadStatePreferred,
            OnLinkPrefixLength: 24,
            ValidLifetime: 3600,
            ..Default::default()
        };
        assert!(preferred_address(&[row], ADDRESS).is_ok());
        assert!(preferred_address(&[row], Ipv4Addr::new(192, 168, 0, 4)).is_err());
        assert!(preferred_address(&[row, row], ADDRESS).is_err());
        for unavailable in [
            MIB_UNICASTIPADDRESS_ROW {
                DadState: IpDadStateTentative,
                ..row
            },
            MIB_UNICASTIPADDRESS_ROW {
                SkipAsSource: true,
                ..row
            },
            MIB_UNICASTIPADDRESS_ROW {
                ValidLifetime: 0,
                ..row
            },
        ] {
            assert!(preferred_address(&[unavailable], ADDRESS).is_err());
        }
    }

    const BINDING: Binding = Binding {
        address: ADDRESS,
        adapter: GUID::from_u128(1),
        prefix: 24,
        created: 1,
    };

    #[test]
    fn private_address_alone_does_not_authorize_a_public_or_inactive_profile() {
        let validate = |connectivity, category| {
            validate_profile(
                BINDING,
                connectivity,
                category,
                GUID::from_u128(2),
                GUID::from_u128(3),
                1,
            )
        };
        for category in [
            NLM_NETWORK_CATEGORY_PUBLIC,
            NLM_NETWORK_CATEGORY_DOMAIN_AUTHENTICATED,
        ] {
            assert!(validate(NLM_CONNECTIVITY_IPV4_INTERNET.0, category).is_err());
        }
        for connectivity in [
            0,
            NLM_CONNECTIVITY_IPV4_NOTRAFFIC.0,
            NLM_CONNECTIVITY_IPV6_INTERNET.0,
        ] {
            assert!(validate(connectivity, NLM_NETWORK_CATEGORY_PRIVATE).is_err());
        }
        for connectivity in [
            NLM_CONNECTIVITY_IPV4_SUBNET.0,
            NLM_CONNECTIVITY_IPV4_LOCALNETWORK.0,
            NLM_CONNECTIVITY_IPV4_INTERNET.0 | NLM_CONNECTIVITY_IPV6_INTERNET.0,
        ] {
            assert!(validate(connectivity, NLM_NETWORK_CATEGORY_PRIVATE).is_ok());
        }
    }

    #[test]
    fn changing_network_or_reassigning_the_same_address_changes_identity() -> Result<()> {
        let network = validate_profile(
            BINDING,
            NLM_CONNECTIVITY_IPV4_SUBNET.0,
            NLM_NETWORK_CATEGORY_PRIVATE,
            GUID::from_u128(2),
            GUID::from_u128(3),
            1,
        )?;
        assert_ne!(
            network,
            PrivateNetwork {
                connected_at: 2,
                ..network
            }
        );
        let changed = GUID::from_u128(4);
        for binding in [
            Binding {
                adapter: changed,
                ..BINDING
            },
            Binding {
                created: 2,
                ..BINDING
            },
            Binding {
                prefix: 16,
                ..BINDING
            },
        ] {
            assert_ne!(network, PrivateNetwork { binding, ..network });
        }
        assert_ne!(
            network,
            PrivateNetwork {
                profile: changed,
                ..network
            }
        );
        assert_ne!(
            network,
            PrivateNetwork {
                connection: changed,
                ..network
            }
        );
        Ok(())
    }
}
