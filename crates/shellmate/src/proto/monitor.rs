//! Map the prototype data into the real monitoring model.
use super::{DATA, bytes, reading};
use crate::monitor::{demo, model::MonitorData};
use shellmate_monitor::{
    services::{ActiveState, Autostart, Service, ServiceList},
    snapshot::Process,
};
use std::sync::Arc;

pub const PORT_SCENES: [&str; 3] = ["mon-local-ports", "mon-local-ports-sel", "mon-local-ports-lsof"];
pub const SERVICE_SCENES: [&str; 2] = ["mon-local-svc", "mon-local-svc-sel"];

pub fn local_services(scene: &str) -> MonitorData {
    use shellmate_monitor::services::launchd::Job;
    let mut data = local();
    data.local_services = true;
    let mut services = Vec::new();
    for (domain, label, program, state) in [
        ("gui/501", "homebrew.mxcl.mysql@8.4", "/opt/homebrew/opt/mysql@8.4/bin/mysqld_safe", "失败"),
        ("gui/501", "homebrew.mxcl.redis", "/opt/homebrew/opt/redis/bin/redis-server", "运行中"),
        ("gui/501", "org.example.sync", "/Applications/Sync.app/Contents/MacOS/Sync", "未运行"),
        ("gui/501", "org.example.periodic-updater", "/Applications/Updater.app/Contents/MacOS/Updater", "上次运行失败"),
        ("system", "com.canonical.multipassd", "/Library/Application Support/com.canonical.multipass/bin/multipassd", "运行中"),
        ("system", "com.youqu.todesk.service", "/Applications/ToDesk.app/Contents/MacOS/ToDesk_Service", "未加载"),
        ("system", "com.apple.example", "/usr/libexec/example", "失败"),
    ] {
        if state == "上次运行失败" && scene != "mon-local-svc" { continue; }
        let homebrew = label.starts_with("homebrew.mxcl.");
        let dir = if label.starts_with("com.apple.") { "/System/Library/LaunchDaemons" } else if domain == "system" { "/Library/LaunchDaemons" } else { "/Users/chen/Library/LaunchAgents" };
        let job = Job { target: format!("{domain}/{label}"), plist: Some(format!("{dir}/{label}.plist")),
            keep_alive: Some(homebrew), loaded: Some(state != "未加载"), log: homebrew.then(|| format!("/opt/homebrew/var/log/{label}.log")) };
        services.push(Service { name: job.formula().unwrap_or(label).into(), windows: None, launchd: Some(job), description: program.into(),
            active: match state { "失败" => ActiveState::Failed, "上次运行失败" => ActiveState::LastRunFailed, "运行中" => ActiveState::Active, _ => ActiveState::Inactive }, sub: state.into(), load: String::new(),
            autostart: if homebrew { Autostart::Enabled } else if state == "未加载" { Autostart::Disabled } else { Autostart::Manual },
            main_pid: (state == "运行中").then_some(if homebrew { 4200 } else { 4540 }), memory: (state == "运行中").then_some(32 << 20), cpu_nsec: None,
            since_monotonic_us: None, since_text: (state == "运行中").then(|| "2026-11-18 16:30:00".into()), result: None,
            exit_status: match state { "失败" => Some(1), "上次运行失败" => Some(78), _ => None }, last_error: (state == "失败").then(|| if homebrew { "上次退出码 1\nStarting MySQL\nOpening data directory\nPermission denied\nInnoDB initialization failed\nAborting" } else { "上次退出码 1" }.into()),
        });
    }
    data.services = Some(Arc::new(ServiceList { error: None, services }));
    data
}

pub fn local_ports(scene: &str) -> MonitorData {
    use shellmate_monitor::ports::{Family, Listener, PortList, PortSource, PortSources, Protocol};
    let mut data = local();
    let lsof = scene == "mon-local-ports-lsof";
    let source = if lsof { PortSource::Lsof } else { PortSource::Netstat };
    let current_user = &data.probe.as_ref().unwrap().user;
    let snapshot = Arc::make_mut(data.snapshot.as_mut().unwrap());
    for (pid, name, user, command) in [(4100, "mysqld", "chen", "mysqld --port=3306"),
        (4200, "redis-server", "chen", "redis-server 127.0.0.1:6379"), (4300, "mDNSResponder", "root", "/usr/sbin/mDNSResponder")] {
        snapshot.processes.push(Process { pid, ppid: 1, name: name.into(), user: user.into(), command: command.into(),
            start_time: u64::from(pid) + 1, state: 'S', cpu_percent: None, rss_bytes: None, mem_percent: None, threads: 1, nice: 0 });
    }
    let rows = [(22, 1, Protocol::Tcp, Family::Both, "*"), (3000, 3550, Protocol::Tcp, Family::V4, "*"),
        (3306, 4100, Protocol::Tcp, Family::V4, "127.0.0.1"), (6379, 4200, Protocol::Tcp, Family::Both, "127.0.0.1"),
        (9010, 2207, Protocol::Tcp, Family::V4, "192.0.2.10"), (5353, 4300, Protocol::Udp, Family::Both, "*")]
        .into_iter().filter_map(|(port, pid, protocol, family, addr)| {
            let proc = snapshot.process(pid).unwrap();
            if lsof && &proc.user != current_user { return None; }
            let mut addresses = vec![addr.to_owned()];
            if port == 6379 { addresses.push("::1".into()); }
            Some(Listener { port, pid, protocol, family, addresses, name: proc.name.clone(),
                user: lsof.then(|| proc.user.clone()), owner_start: Some(proc.start_time) })
        }).collect();
    data.ports = Some(Arc::new(PortList { rows: Some(Arc::new(rows)), sources: PortSources {tcp: source, udp: source}, error: None }));
    data
}

#[test]
fn launchd_scenes_filter_apple_keep_domains_distinct_and_confirm_keepalive() {
    use crate::monitor::{model, services};
    use shellmate_monitor::commands::ServiceAction;
    let data = local_services("mon-local-svc");
    let list = data.services.as_deref().unwrap();
    let rows = services::rows(list, "", services::ServiceFilter::All);
    assert_eq!(rows.len(), 6);
    assert_eq!((&*rows[0].name, &*rows[1].description), ("mysql@8.4（Homebrew）", "homebrew.mxcl.redis"));
    assert_eq!(rows[1].name, "redis（Homebrew）");
    assert_eq!(services::filtered_rows(list, "", services::ServiceFilter::All, true).len(), 7);
    let header = model::header(&data, model::Page::Services, "本机");
    assert_eq!(header.tabs.iter().find(|tab| tab.page == model::Page::Services).unwrap().badge, Some(("1 失败".into(), model::Tone::Err)));
    let attention = model::attention(&data);
    assert_eq!(attention.iter().filter(|item| item.tag == "服务").map(|item| &*item.title).collect::<Vec<_>>(),
        ["mysql@8.4 已停止（退出码 1）"]);
    let updater = list.get("gui/501/org.example.periodic-updater").unwrap();
    let detail = services::detail(updater, None, data.probe.as_deref());
    assert_eq!((detail.state.as_str(), detail.tone, detail.failure.as_deref()),
        ("上次运行失败", model::Tone::Warn, Some("上次退出码 78")));
    assert_eq!(services::rows(list, "", services::ServiceFilter::Failed).len(), 1);
    let redis = services::shown(list, &rows, Some("gui/501/homebrew.mxcl.redis")).unwrap();
    let detail = services::detail(redis, None, data.probe.as_deref());
    assert!(detail.buttons.iter().any(|button| button.enabled && button.label == "停止（本次登录内不再自动启动）"));
    assert!(!detail.buttons.iter().any(|button| button.action == ServiceAction::Reload));
    assert!(detail.log.is_some());
    assert!(services::plan(ServiceAction::Stop, redis, data.probe.as_deref().unwrap()).unwrap().confirm.unwrap().text.contains("本次登录内不再自动启动"));
    let system = list.get("system/com.canonical.multipassd").unwrap();
    let mut duplicate = system.clone();
    let job = duplicate.launchd.as_mut().unwrap();
    job.target = "gui/501/com.canonical.multipassd".into();
    job.plist = Some("/System/Library/LaunchAgents/alternative.plist".into());
    let list = ServiceList { error: None, services: vec![system.clone(), duplicate] };
    assert!(list.get("gui/501/com.canonical.multipassd").unwrap().apple());
    let rows = services::rows(&list, "", services::ServiceFilter::All);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].key, system.key());
    assert!(services::detail(system, None, data.probe.as_deref()).log.is_none());
}

pub fn local_disks() -> MonitorData {
    let mut data = local();
    let snapshot = Arc::make_mut(data.snapshot.as_mut().unwrap());
    snapshot.disks = [("/Volumes/Studio SSD", 42), ("/Volumes/客户数据平台 Production Backups", 96),
        ("/", 88), ("/Volumes/Archive", 81), ("/Volumes/Production Media Library", 81)]
        .into_iter().enumerate().map(|(index, (mount, percent))| shellmate_monitor::Disk {
            filesystem: format!("/dev/disk{}s1", index + 3), mount: mount.into(), percent,
            total: 100 << 30, used: u64::from(percent) << 30, available: u64::from(100 - percent) << 30,
        }).collect();
    data
}

#[test]
fn disk_scene_prefers_root_then_fullest_then_name_and_alerts_for_hidden_mounts() {
    use crate::monitor::model;
    let data = local_disks();
    let cards = model::cards(data.snapshot.as_deref());
    assert_eq!(cards.hidden_disks, 2);
    assert_eq!(cards.disks.iter().map(|disk| disk.mount.as_str()).collect::<Vec<_>>(),
        ["/", "/Volumes/客户数据平台 Production Backups", "/Volumes/Archive"]);
    assert!(model::attention(&data).iter().any(|item| item.title.contains("Production Media Library")));
}

pub fn local() -> MonitorData {
    use shellmate_monitor::{CpuCard, Disk, MemoryCard, Phase, Probe};
    let gib = 1u64 << 30;
    let probe = Probe { local_hardware: Some("Apple M4 · arm64".into()), os_name: Some("macOS 15.1".into()),
        kernel: "Darwin 24.1.0".into(), user: "chen".into(), uid: Some(501), ..Probe::unknown() };
    let mut snapshot = demo::snapshot();
    snapshot.host.os_name.clone_from(&probe.os_name); snapshot.host.kernel.clone_from(&probe.kernel);
    snapshot.host.cores = 10; snapshot.host.uptime_secs = 3.5 * 86400.;
    snapshot.cpu = Some(CpuCard { percent: Some(21.), per_core: [45.,38.,35.,30.,16.,15.,12.,10.,5.,4.].map(Some).to_vec(),
        history: snapshot.cpu.unwrap().history });
    snapshot.memory = Some(MemoryCard { total: 24*gib, used: 14*gib, available: 10*gib, cache: 5*gib, swap_used: gib/4, swap_total: gib });
    snapshot.disks = [("/", "/dev/disk3s5", 500, 310),("/Volumes/Studio SSD", "/dev/disk5s1", 1000, 420)].map(|(mount,device,total,used)| Disk {
        mount: mount.into(), filesystem: device.into(), total: total*gib, used: used*gib, available: (total-used)*gib, percent: (100*used/total) as u8,
    }).into();
    snapshot.network.as_mut().unwrap().interface = "非回环接口合计".into();
    snapshot.temperature = None; snapshot.zombies = 0;
    snapshot.processes = [(0,0,"root","kernel_task",12.,300), (1,0,"root","launchd",1.,24),
        (141,1,"_windowserver","WindowServer",23.,380), (2207,1,"chen","Shellmate",7.,210), (3550,2207,"chen","node",34.,420)]
        .map(|(pid,ppid,user,name,cpu,mib)| Process { pid,ppid,user:user.into(),name:name.into(),command:match name {
            "Shellmate" => "/Applications/Shellmate.app/Contents/MacOS/Shellmate", "node" => "node dev server.js", other => other
        }.into(), state:'S', cpu_percent:Some(cpu), rss_bytes:Some(mib<<20), mem_percent:Some(100.*mib as f32 / (24.*1024.)), threads:0, nice:0, start_time:u64::from(pid)+1 }).into();
    MonitorData { phase: Phase::Collecting, probe: Some(Arc::new(probe)), snapshot: Some(Arc::new(snapshot)), ..MonitorData::empty() }
}

#[test]
fn local_fixture_has_three_pages_and_no_linux_actions() {
    use crate::monitor::{model, process};
    use model::Page;
    let data = local();
    let header = model::header(&data, Page::Overview, "本机");
    assert_eq!(header.tabs.iter().map(|tab| tab.page).collect::<Vec<_>>(), [Page::Overview, Page::Processes, Page::Docker]);
    assert!(header.chips.iter().any(|chip| chip.text.contains("Apple M4")));
    assert!(model::docker_page(data.probe.as_deref()).unwrap().title.contains("未检测到 Docker"));
    let snapshot = data.snapshot.as_ref().unwrap();
    assert_eq!(snapshot.host.cores, snapshot.cpu.as_ref().unwrap().per_core.len());
    let buttons = process::buttons(snapshot.process(141).unwrap(), data.probe.as_deref());
    assert!(buttons.iter().all(|b| b.action != process::ProcessAction::Strace && b.enabled));
    assert!(data.services.is_none());
}
fn seconds(text: &str) -> u64 {
    text.split_whitespace()
        .map(|s| {
            let n = s
                .chars()
                .take_while(char::is_ascii_digit)
                .collect::<String>()
                .parse::<u64>()
                .unwrap_or(0);
            n * if s.contains("min") {
                60
            } else if s.contains('h') {
                3600
            } else if s.contains('d') {
                86400
            } else {
                1
            }
        })
        .sum()
}
pub fn data(scene: &str, dark: bool) -> MonitorData {
    let readings = reading(scene, dark);
    let mut data = demo::data("overview");
    let mut snapshot = demo::snapshot();
    snapshot.memory.as_mut().unwrap().total = (15.6 * (1u64 << 30) as f64) as u64;
    snapshot.memory.as_mut().unwrap().used = ((readings.memory_gib - 0.04) * (1u64 << 30) as f64) as u64;
    snapshot.memory.as_mut().unwrap().cache = (2.8 * (1u64 << 30) as f64) as u64;
    snapshot.cpu.as_mut().unwrap().percent = Some(readings.cpu);
    snapshot.cpu.as_mut().unwrap().per_core = readings.cores.into_iter().map(Some).collect();
    snapshot.network.as_mut().unwrap().rx_per_sec = Some(readings.net[0] * (1u64 << 20) as f64);
    snapshot.network.as_mut().unwrap().tx_per_sec = Some(readings.net[1] * (1u64 << 20) as f64);
    snapshot.disks[0].percent = 67;
    snapshot.disks[2].percent = 24;
    snapshot.processes = DATA["PROCS"]
        .a()
        .iter()
        .map(|p| {
            let pid = p["pid"].n() as u32;
            Process {
                pid,
                ppid: p["pp"].n() as u32,
                user: p["u"].s().into(),
                name: p["cmd"].s().split_whitespace().next().unwrap_or("").into(),
                command: p["cmd"].s().into(),
                state: p["st"].s().chars().next().unwrap_or('S'),
                cpu_percent: Some(
                    readings
                        .processes
                        .iter()
                        .find(|(id, _)| *id == pid)
                        .map_or(p["cpu"].n() as f32, |(_, cpu)| *cpu),
                ),
                mem_percent: Some(p["mem"].n() as f32),
                rss_bytes: Some(bytes(p["rss"].s())),
                threads: 1,
                nice: 0,
                start_time: u64::from(pid) * 100,
            }
        })
        .collect();
    snapshot.processes.sort_by_key(|process| process.pid); // Snapshot::process uses binary search.
    snapshot.zombies = 0; // The captured attention list has services, containers, and disk only.
    data.snapshot = Some(Arc::new(snapshot));
    let services = DATA["SERVICES"]
        .a()
        .iter()
        .map(|v| Service {
            windows: None, launchd: None,
            name: v["n"].s().into(),
            description: v["d"].s().into(),
            load: "loaded".into(),
            active: ActiveState::parse(v["a"].s()),
            sub: v["sub"].s().into(),
            autostart: if v["en"].b() {
                Autostart::Enabled
            } else {
                Autostart::Disabled
            },
            main_pid: v["pid"].s().parse().ok(),
            memory: (!matches!(v["mem"].s(), "" | "—")).then(|| bytes(v["mem"].s())),
            cpu_nsec: (!matches!(v["cpu"].s(), "" | "—")).then(|| seconds(v["cpu"].s()) * 1_000_000_000),
            since_monotonic_us: None,
            since_text: Some(v["since"].s().into()),
            result: None,
            exit_status: None,
            last_error: if v["a"].s() == "failed" {
                Some("ERROR: [pool www] cannot get uid for user 'www-data2'".into())
            } else {
                None
            },
        })
        .collect();
    data.services = Some(Arc::new(ServiceList { error: None, services }));
    let mut docker = demo::containers();
    for container in &mut docker.containers {
        if let Some(v) = DATA["CTRS"].a().iter().find(|v| v["n"].s() == container.name) {
            container.id = v["id"].s().into();
            container.image = v["img"].s().into();
            container.status = v["up"].s().into();
            container.cpu_percent = (!matches!(v["cpu"], super::V::Null)).then(|| {
                readings
                    .docker_cpu
                    .iter()
                    .find(|(name, _)| *name == container.name)
                    .map_or(v["cpu"].n(), |(_, cpu)| *cpu)
            });
            container.mem_used = (!matches!(v["mem"].s(), "" | "—")).then(|| bytes(v["mem"].s()));
        }
    }
    // Captured readings replace demo container IDs; keep resource endpoints in the same namespace.
    for network in Arc::make_mut(&mut docker.resources).networks.items.iter_mut().flatten() {
        for endpoint in network.endpoints.iter_mut().flatten() {
            if let Some(container) = docker.containers.iter().find(|c| c.name == endpoint.name) {
                endpoint.id = container.id.clone();
            }
        }
    }
    data.docker = Some(Arc::new(docker));
    data
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn every_monitor_fixture_has_the_prototype_lists_and_fixed_readings() {
        for dark in [false, true] {
            for scene in ["mon-ov", "mon-proc", "mon-svc", "mon-dk"] {
                let model = data(scene, dark);
                let snapshot = model.snapshot.unwrap();
                assert_eq!(snapshot.processes.len(), 15);
                assert!(snapshot.process(2207).is_some(), "the fixture must support binary PID lookup for selection");
                assert_eq!(snapshot.host.cores, 4);
                assert_eq!(model.services.unwrap().services.len(), DATA["SERVICES"].a().len());
                assert_eq!(model.docker.unwrap().containers.len(), 6);
                assert_eq!(
                    snapshot.cpu.as_ref().unwrap().percent,
                    Some(reading(scene, dark).cpu)
                );
                assert_eq!(
                    crate::monitor::format::percent_whole(Some(
                        snapshot.memory.as_ref().unwrap().used_percent()
                    )),
                    crate::monitor::format::percent_whole(Some(
                        ((reading(scene, dark).memory_gib - 0.04) / 15.6 * 100.) as f32
                    ))
                );
            }
        }
    }
}
