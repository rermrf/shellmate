//! IP Helper provides numeric addresses and owners without parsing localized command output.
use crate::ports::{Family, Listener, PortSource, PortSources, Protocol};
use std::{
    collections::BTreeMap,
    io,
    mem::{offset_of, size_of},
    net::{Ipv4Addr, Ipv6Addr},
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
};
use windows_sys::Win32::{
    Foundation::{ERROR_INSUFFICIENT_BUFFER, FILETIME, NO_ERROR},
    NetworkManagement::IpHelper::*,
    Networking::WinSock::{AF_INET, AF_INET6},
    System::Threading::{
        GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
    },
};

// IP Helper tables contain a variable trailing array; account for its actual C offset,
// and retry if sockets were added between sizing and reading. All allocations are bounded.
// SAFETY: T must be the integer-only Win32 row type written by query at offset.
unsafe fn table<T: Copy>(
    offset: usize,
    mut query: impl FnMut(*mut std::ffi::c_void, &mut u32) -> u32,
) -> io::Result<Vec<T>> {
    let mut required = 4096_u32;
    for _ in 0..5 {
        if required as usize > 16 << 20 || (required as usize) < offset {
            return Err(io::Error::other("Windows 端口表大小无效"));
        }
        // u64 storage provides sufficient alignment for these DWORD-based tables.
        let mut buffer = vec![0_u64; (required as usize).div_ceil(size_of::<u64>())];
        let capacity = buffer.len() * size_of::<u64>();
        let mut bytes = capacity as u32;
        let result = query(buffer.as_mut_ptr().cast(), &mut bytes);
        if result == ERROR_INSUFFICIENT_BUFFER {
            required = bytes.max(required.saturating_mul(2));
            continue;
        }
        if result != NO_ERROR {
            return Err(io::Error::from_raw_os_error(result as i32));
        }
        if bytes as usize > capacity || (bytes as usize) < offset {
            return Err(io::Error::other("Windows 端口表不完整"));
        }
        let base = buffer.as_ptr().cast::<u8>();
        // SAFETY: the initialized buffer has at least the DWORD header and the row offset.
        let count = unsafe { base.cast::<u32>().read_unaligned() } as usize;
        if count > (bytes as usize - offset) / size_of::<T>() {
            return Err(io::Error::other("Windows 端口表行数无效"));
        }
        return Ok((0..count)
            .map(|i| {
                // SAFETY: count was bounded by initialized storage; query writes integer-only rows.
                unsafe {
                    base.add(offset + i * size_of::<T>())
                        .cast::<T>()
                        .read_unaligned()
                }
            })
            .collect());
    }
    Err(io::Error::other("端口列表正在变化，请稍后重试"))
}

fn v4(address: u32) -> String {
    Ipv4Addr::from(address.to_ne_bytes()).to_string()
}
fn v6(address: [u8; 16], scope: u32) -> String {
    let ip = Ipv6Addr::from(address);
    if scope == 0 {
        ip.to_string()
    } else {
        format!("{ip}%{scope}")
    }
}
fn row(protocol: Protocol, family: Family, address: String, port: u32, pid: u32) -> Listener {
    Listener {
        protocol,
        family,
        addresses: vec![address],
        port: u16::from_be(port as u16),
        pid,
        name: format!("PID {pid}"),
        user: None,
        // Unknown ownership must not join a later process that happens to use this PID.
        owner_start: Some(0),
    }
}

fn sockets() -> io::Result<Vec<Listener>> {
    let mut rows = Vec::new();
    // SAFETY: every table class/family matches its documented C table and row layout.
    unsafe {
        let tcp4 = table::<MIB_TCPROW_OWNER_PID>(
            offset_of!(MIB_TCPTABLE_OWNER_PID, table),
            |buffer, size| {
                GetExtendedTcpTable(
                    buffer,
                    size,
                    0,
                    AF_INET as u32,
                    TCP_TABLE_OWNER_PID_LISTENER,
                    0,
                )
            },
        )?;
        rows.extend(
            tcp4.into_iter()
                .filter(|r| r.dwState == MIB_TCP_STATE_LISTEN as u32)
                .map(|r| {
                    row(
                        Protocol::Tcp,
                        Family::V4,
                        v4(r.dwLocalAddr),
                        r.dwLocalPort,
                        r.dwOwningPid,
                    )
                }),
        );
        let tcp6 = table::<MIB_TCP6ROW_OWNER_PID>(
            offset_of!(MIB_TCP6TABLE_OWNER_PID, table),
            |buffer, size| {
                GetExtendedTcpTable(
                    buffer,
                    size,
                    0,
                    AF_INET6 as u32,
                    TCP_TABLE_OWNER_PID_LISTENER,
                    0,
                )
            },
        )?;
        rows.extend(
            tcp6.into_iter()
                .filter(|r| r.dwState == MIB_TCP_STATE_LISTEN as u32)
                .map(|r| {
                    row(
                        Protocol::Tcp,
                        Family::V6,
                        v6(r.ucLocalAddr, r.dwLocalScopeId),
                        r.dwLocalPort,
                        r.dwOwningPid,
                    )
                }),
        );
        let udp4 = table::<MIB_UDPROW_OWNER_PID>(
            offset_of!(MIB_UDPTABLE_OWNER_PID, table),
            |buffer, size| {
                GetExtendedUdpTable(buffer, size, 0, AF_INET as u32, UDP_TABLE_OWNER_PID, 0)
            },
        )?;
        rows.extend(udp4.into_iter().map(|r| {
            row(
                Protocol::Udp,
                Family::V4,
                v4(r.dwLocalAddr),
                r.dwLocalPort,
                r.dwOwningPid,
            )
        }));
        let udp6 = table::<MIB_UDP6ROW_OWNER_PID>(
            offset_of!(MIB_UDP6TABLE_OWNER_PID, table),
            |buffer, size| {
                GetExtendedUdpTable(buffer, size, 0, AF_INET6 as u32, UDP_TABLE_OWNER_PID, 0)
            },
        )?;
        rows.extend(udp6.into_iter().map(|r| {
            row(
                Protocol::Udp,
                Family::V6,
                v6(r.ucLocalAddr, r.dwLocalScopeId),
                r.dwLocalPort,
                r.dwOwningPid,
            )
        }));
    }
    rows.retain(|r| r.port != 0);
    rows.sort_by(|a, b| {
        (a.port, a.protocol, a.pid, a.family, &a.addresses).cmp(&(
            b.port,
            b.protocol,
            b.pid,
            b.family,
            &b.addresses,
        ))
    });
    rows.dedup();
    Ok(rows)
}

struct Owner {
    // Keep process objects alive until the second table read has completed, preventing PID reuse.
    _handle: OwnedHandle,
    start: u64,
    name: String,
}
impl Owner {
    fn query(pid: u32) -> Option<Self> {
        // SAFETY: handles are checked and owned, and Win32 receives correctly sized buffers.
        unsafe {
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if handle.is_null() {
                return None;
            }
            let handle = OwnedHandle::from_raw_handle(handle);
            let mut times = [FILETIME::default(); 4];
            if GetProcessTimes(
                handle.as_raw_handle(),
                &mut times[0],
                &mut times[1],
                &mut times[2],
                &mut times[3],
            ) == 0
            {
                return None;
            }
            let start = super::creation_seconds(times[0]);
            let mut name = vec![0_u16; 32768];
            let mut length = name.len() as u32;
            let name = if QueryFullProcessImageNameW(
                handle.as_raw_handle(),
                0,
                name.as_mut_ptr(),
                &mut length,
            ) != 0
            {
                String::from_utf16_lossy(&name[..length as usize])
                    .rsplit(['\\', '/'])
                    .next()
                    .unwrap_or("")
                    .to_owned()
            } else {
                format!("PID {pid}")
            };
            Some(Self {
                _handle: handle,
                start,
                name,
            })
        }
    }
}

pub(crate) fn sample() -> io::Result<(PortSources, Vec<Listener>)> {
    let mut owners = BTreeMap::new();
    for row in sockets()? {
        owners
            .entry(row.pid)
            .or_insert_with(|| Owner::query(row.pid));
    }
    let mut rows = sockets()?;
    for row in &mut rows {
        if let Some(Some(owner)) = owners.get(&row.pid) {
            row.owner_start = Some(owner.start);
            row.name.clone_from(&owner.name);
        }
    }
    Ok((
        PortSources {
            tcp: PortSource::Native,
            udp: PortSource::Native,
        },
        rows,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{TcpListener, TcpStream, UdpSocket};

    #[test]
    fn native_tables_find_tcp_udp_and_both_families_without_connected_sockets() {
        let tcp = TcpListener::bind("127.0.0.1:0").unwrap();
        let udp = UdpSocket::bind("127.0.0.1:0").unwrap();
        let tcp6 = TcpListener::bind("[::1]:0").unwrap();
        let udp6 = UdpSocket::bind("[::1]:0").unwrap();
        let stream = TcpStream::connect(tcp.local_addr().unwrap()).unwrap();
        let (_accepted, _) = tcp.accept().unwrap();
        let (sources, rows) = sample().unwrap();
        assert_eq!(
            sources,
            PortSources {
                tcp: PortSource::Native,
                udp: PortSource::Native
            }
        );
        let mut system = super::super::Sampler::default();
        system.sample();
        for (address, protocol, family) in [
            (tcp.local_addr().unwrap(), Protocol::Tcp, Family::V4),
            (udp.local_addr().unwrap(), Protocol::Udp, Family::V4),
            (tcp6.local_addr().unwrap(), Protocol::Tcp, Family::V6),
            (udp6.local_addr().unwrap(), Protocol::Udp, Family::V6),
        ] {
            let row = rows
                .iter()
                .find(|r| {
                    r.pid == std::process::id()
                        && r.port == address.port()
                        && r.protocol == protocol
                        && r.family == family
                })
                .unwrap();
            assert_eq!(row.addresses, [address.ip().to_string()]);
            assert!(row.owner_start.unwrap() > 0);
            assert!(row.owner(Some(&system.snapshot)).is_some());
            assert!(!row.name.starts_with("PID "));
        }
        assert!(!rows.iter().any(|r| r.protocol == Protocol::Tcp
            && r.family == Family::V4
            && r.pid == std::process::id()
            && r.port == stream.local_addr().unwrap().port()));
        let old_port = udp.local_addr().unwrap().port();
        drop(udp);
        assert!(
            !sample()
                .unwrap()
                .1
                .iter()
                .any(|r| r.protocol == Protocol::Udp
                    && r.pid == std::process::id()
                    && r.port == old_port
                    && r.family == Family::V4)
        );
    }

    #[test]
    fn decodes_network_byte_order_and_ipv6_scopes() {
        assert_eq!(v4(u32::from_ne_bytes([127, 0, 0, 1])), "127.0.0.1");
        assert_eq!(
            v6("fe80::1234".parse::<Ipv6Addr>().unwrap().octets(), 8),
            "fe80::1234%8"
        );
        let row = row(
            Protocol::Tcp,
            Family::V4,
            "0.0.0.0".into(),
            43210_u16.to_be() as u32,
            123,
        );
        assert_eq!(row.port, 43210);
        assert_eq!(row.owner_start, Some(0));
    }

    #[test]
    fn table_retries_growth_and_rejects_truncated_or_unbounded_data() {
        let mut calls = 0;
        // SAFETY: this fixture writes exactly a DWORD count and integer-only row.
        let rows = unsafe {
            table::<MIB_UDPROW_OWNER_PID>(4, |buffer, size| {
                calls += 1;
                if calls == 1 {
                    *size = 8192;
                    return ERROR_INSUFFICIENT_BUFFER;
                }
                buffer.cast::<u32>().write(1);
                buffer
                    .cast::<u8>()
                    .add(4)
                    .cast::<MIB_UDPROW_OWNER_PID>()
                    .write_unaligned(MIB_UDPROW_OWNER_PID {
                        dwOwningPid: 42,
                        ..Default::default()
                    });
                NO_ERROR
            })
        }
        .unwrap();
        assert_eq!(calls, 2);
        assert_eq!(rows[0].dwOwningPid, 42);
        // SAFETY: the invalid count is rejected before any row is read.
        assert!(
            unsafe {
                table::<MIB_UDPROW_OWNER_PID>(4, |buffer, _| {
                    buffer.cast::<u32>().write(u32::MAX);
                    NO_ERROR
                })
            }
            .is_err()
        );
        // SAFETY: this fixture never exposes a row; an unbounded retry is rejected.
        assert!(
            unsafe {
                table::<MIB_UDPROW_OWNER_PID>(4, |_, size| {
                    *size = u32::MAX;
                    ERROR_INSUFFICIENT_BUFFER
                })
            }
            .is_err()
        );
    }
}
