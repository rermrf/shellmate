//! Windows measurements use the already locked sysinfo backend, without shell commands.
use crate::{CpuCard, Disk, MemoryCard, NetworkCard, Probe, Process, Snapshot};
use std::{
    collections::{BTreeMap, HashSet},
    time::Instant,
};
use sysinfo::{Disks, Networks, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind, Users};

#[cfg(windows)]
pub(crate) mod docker;
#[cfg(windows)]
pub(crate) mod ports;
#[cfg(windows)]
pub(crate) mod services;

#[cfg(windows)]
pub(crate) fn creation_seconds(time: windows_sys::Win32::Foundation::FILETIME) -> u64 {
    ((u64::from(time.dwHighDateTime) << 32) | u64::from(time.dwLowDateTime))
        .saturating_sub(116_444_736_000_000_000) / 10_000_000
}

type Counters = BTreeMap<String, (u64, u64)>;

fn push<T>(history: &mut Vec<T>, value: T) {
    if history.len() >= crate::snapshot::HISTORY_POINTS {
        history.remove(0);
    }
    history.push(value);
}

fn rates(before: &Counters, after: &Counters, elapsed: f64) -> Option<(f64, f64)> {
    if !elapsed.is_finite() || elapsed <= 0.0 {
        return None;
    }
    let mut sum = None;
    for (name, &(rx, tx)) in after {
        let Some(&(old_rx, old_tx)) = before.get(name) else {
            continue;
        };
        let (Some(rx), Some(tx)) = (rx.checked_sub(old_rx), tx.checked_sub(old_tx)) else {
            continue;
        };
        let total = sum.get_or_insert((0.0, 0.0));
        total.0 += rx as f64 / elapsed;
        total.1 += tx as f64 / elapsed;
    }
    sum
}

#[derive(Default)]
pub(crate) struct Sampler {
    system: System,
    disks: Disks,
    networks: Networks,
    users: Users,
    initialized: bool,
    identities: HashSet<(u32, u64)>,
    network: Option<(Instant, Counters)>,
    pub(crate) snapshot: Snapshot,
}

impl Sampler {
    pub(crate) fn sample(&mut self) {
        self.system.refresh_cpu_usage();
        self.system.refresh_memory();
        self.system.refresh_processes_specifics(
            ProcessesToUpdate::All,
            ProcessRefreshKind::new()
                .with_cpu()
                .with_memory()
                .with_user(UpdateKind::OnlyIfNotSet)
                .with_cmd(UpdateKind::OnlyIfNotSet),
        );
        if !self.initialized {
            self.users.refresh_list();
        }
        let host = &mut self.snapshot.host;
        host.os_name = System::long_os_version().or_else(System::name);
        host.kernel = format!("Windows {}", System::kernel_version().unwrap_or_default());
        host.uptime_secs = System::uptime() as f64;
        host.cores = self.system.cpus().len();
        let cpu = self.snapshot.cpu.get_or_insert_with(CpuCard::default);
        cpu.percent = self
            .initialized
            .then(|| self.system.global_cpu_usage().clamp(0.0, 100.0));
        cpu.per_core = self
            .system
            .cpus()
            .iter()
            .map(|c| self.initialized.then(|| c.cpu_usage().clamp(0.0, 100.0)))
            .collect();
        if let Some(value) = cpu.percent {
            push(&mut cpu.history, value);
        }
        let total = self.system.total_memory();
        let available = self.system.available_memory().min(total);
        self.snapshot.memory = Some(MemoryCard {
            total,
            used: total - available,
            available,
            cache: 0,
            swap_total: self.system.total_swap(),
            swap_used: self.system.used_swap(),
        });
        self.disks.refresh_list();
        self.snapshot.disks = self
            .disks
            .iter()
            .filter(|d| d.total_space() > 0)
            .map(|d| {
                let total = d.total_space();
                let available = d.available_space().min(total);
                Disk {
                    mount: d.mount_point().to_string_lossy().into_owned(),
                    filesystem: d.file_system().to_string_lossy().into_owned(),
                    total,
                    used: total - available,
                    available,
                    percent: ((total - available) as f64 / total as f64 * 100.0)
                        .round()
                        .clamp(0.0, 100.0) as u8,
                }
            })
            .collect();
        self.networks.refresh_list();
        let now = Instant::now();
        let counters: Counters = self
            .networks
            .iter()
            .filter(|(_, n)| {
                !n.ip_networks().is_empty()
                    && n.ip_networks().iter().any(|ip| !ip.addr.is_loopback())
            })
            .map(|(name, n)| (name.clone(), (n.total_received(), n.total_transmitted())))
            .collect();
        let speed = self
            .network
            .as_ref()
            .and_then(|(at, old)| rates(old, &counters, now.duration_since(*at).as_secs_f64()));
        let network = self.snapshot.network.get_or_insert_with(|| NetworkCard {
            interface: "非回环接口合计".into(),
            ..Default::default()
        });
        network.rx_per_sec = speed.map(|r| r.0);
        network.tx_per_sec = speed.map(|r| r.1);
        if let Some((rx, tx)) = speed {
            push(&mut network.rx_history, rx);
            push(&mut network.tx_history, tx);
        }
        self.network = Some((now, counters));
        self.snapshot.processes = self
            .system
            .processes()
            .iter()
            .map(|(pid, p)| {
                let pid = pid.as_u32();
                let name = p.name().to_string_lossy().into_owned();
                let command = if p.cmd().is_empty() {
                    name.clone()
                } else {
                    p.cmd()
                        .iter()
                        .map(|a| a.to_string_lossy())
                        .collect::<Vec<_>>()
                        .join(" ")
                        .chars()
                        .take(2048)
                        .collect()
                };
                let start_time = p.start_time();
                Process {
                    pid,
                    ppid: p.parent().map_or(0, |p| p.as_u32()),
                    name,
                    command,
                    user: p
                        .user_id()
                        .and_then(|uid| self.users.get_user_by_id(uid))
                        .map_or_else(String::new, |u| u.name().into()),
                    state: match p.status() {
                        sysinfo::ProcessStatus::Run => 'R',
                        sysinfo::ProcessStatus::Sleep => 'S',
                        sysinfo::ProcessStatus::Stop => 'T',
                        _ => '?',
                    },
                    cpu_percent: self
                        .identities
                        .contains(&(pid, start_time))
                        .then(|| p.cpu_usage()),
                    mem_percent: (total > 0)
                        .then(|| (p.memory() as f64 / total as f64 * 100.0) as f32),
                    rss_bytes: Some(p.memory()),
                    threads: 0,
                    nice: 0,
                    start_time,
                }
            })
            .collect();
        self.snapshot.processes.sort_by_key(|p| p.pid);
        self.identities = self
            .snapshot
            .processes
            .iter()
            .map(|p| (p.pid, p.start_time))
            .collect();
        self.initialized = true;
    }

    pub(crate) fn probe(&self) -> Probe {
        Probe {
            local_hardware: Some(
                self.system
                    .cpus()
                    .first()
                    .map_or("", |c| c.brand())
                    .to_owned(),
            ),
            kernel: self.snapshot.host.kernel.clone(),
            os_name: self.snapshot.host.os_name.clone(),
            uptime_secs: Some(self.snapshot.host.uptime_secs),
            user: std::env::var("USERNAME").unwrap_or_default(),
            ..Probe::unknown()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn network_rates_ignore_new_removed_and_reset_adapters() {
        let before = Counters::from([
            ("old".into(), (100, 200)),
            ("reset".into(), (500, 500)),
            ("removed".into(), (999, 999)),
        ]);
        let after = Counters::from([
            ("old".into(), (300, 300)),
            ("reset".into(), (1, 1)),
            ("new".into(), (9000, 9000)),
        ]);
        assert_eq!(rates(&before, &after, 2.0), Some((100.0, 50.0)));
        assert_eq!(rates(&before, &after, 0.0), None);
        assert_eq!(rates(&Counters::new(), &after, 2.0), None);
    }
    #[test]
    fn sampler_reports_real_memory_disks_and_processes_without_initial_rates() {
        let mut sampler = Sampler::default();
        sampler.sample();
        let snapshot = &sampler.snapshot;
        assert!(snapshot.host.cores > 0);
        assert!(snapshot.memory.unwrap().total > 0);
        assert!(snapshot.cpu.as_ref().unwrap().percent.is_none());
        assert!(snapshot.process(std::process::id()).is_some());
        assert!(snapshot.processes.iter().all(|p| p.cpu_percent.is_none()));
        assert!(sampler.probe().local_windows());
        std::thread::sleep(sysinfo::MINIMUM_CPU_UPDATE_INTERVAL);
        sampler.sample();
        assert!(sampler.snapshot.cpu.as_ref().unwrap().percent.is_some());
        assert!(
            sampler
                .snapshot
                .process(std::process::id())
                .unwrap()
                .cpu_percent
                .is_some()
        );
        assert!(
            sampler
                .snapshot
                .disks
                .iter()
                .all(|d| d.used <= d.total && d.percent <= 100)
        );
    }
    #[test]
    fn history_remains_bounded() {
        let mut history = vec![];
        for i in 0..200 {
            push(&mut history, i);
        }
        assert_eq!(history.len(), crate::snapshot::HISTORY_POINTS);
        assert_eq!(history.last(), Some(&199));
    }
}
