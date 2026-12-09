//! Network inventory and validated, literal network commands.
use super::{objects, text, validate_target};
use crate::commands::{BuildError, Command};
use serde_json::Value;
use std::{collections::BTreeMap, net::IpAddr};

/// An IPAM address range reported by the engine.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Subnet {
    /// IPv4 or IPv6 CIDR.
    pub subnet: String,
    /// Gateway address.
    pub gateway: String,
    /// Optional allocation range.
    pub ip_range: String,
}
/// An endpoint, including endpoints absent from the container inventory.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Endpoint {
    /// Container or engine endpoint identity.
    pub id: String,
    /// Display name.
    pub name: String,
    /// IPv4 address with prefix length.
    pub ipv4: String,
    /// IPv6 address with prefix length.
    pub ipv6: String,
}
/// Full network inspect metadata.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Network {
    /// Immutable network identity used for mutations.
    pub id: String,
    /// Engine namespace name.
    pub name: String,
    /// Network driver.
    pub driver: String,
    /// Local, swarm or global scope.
    pub scope: String,
    /// Creation timestamp.
    pub created: String,
    /// IP address management driver.
    pub ipam_driver: String,
    /// Address ranges.
    pub subnets: Vec<Subnet>,
    /// None means endpoint information was absent, not a known empty list.
    pub endpoints: Option<Vec<Endpoint>>,
    /// Restricted to internal communication.
    pub internal: bool,
    /// IPv6 is enabled.
    pub ipv6: bool,
    /// Standalone containers may attach to an overlay network.
    pub attachable: bool,
    /// Swarm routing mesh network.
    pub ingress: bool,
    /// Driver options.
    pub options: BTreeMap<String, String>,
    /// Labels, including Compose ownership.
    pub labels: BTreeMap<String, String>,
}
impl Network {
    /// Built-in and routing mesh networks cannot be deleted from this UI.
    pub fn protected(&self) -> bool {
        matches!(self.name.as_str(), "bridge" | "host" | "none" | "podman")
            || matches!(self.driver.as_str(), "host" | "null")
            || self.ingress
    }
    /// Exclude namespace-only and non-attachable swarm networks; plugins validate their own requirements.
    pub fn can_connect(&self) -> bool {
        !self.ingress
            && !self.driver.is_empty()
            && !matches!(self.driver.as_str(), "host" | "null")
            && ((self.scope != "swarm" && self.driver != "overlay") || self.attachable)
    }
}
fn map(value: &Value, key: &str) -> BTreeMap<String, String> {
    value
        .get(key)
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter_map(|(key, value)| Some((key.clone(), value.as_str()?.to_owned())))
        .collect()
}
fn flag(value: &Value, key: &str) -> bool {
    value.get(key).and_then(Value::as_bool).unwrap_or(false)
}
/// Parse network inspect output; malformed endpoint lists must never appear unused.
pub fn parse_networks(output: &str) -> Result<Vec<Network>, String> {
    let mut networks = BTreeMap::new();
    for value in objects(output)? {
        let value = if value.get("Id").is_none() && value.get("id").is_some() {
            normalize_podman(value)?
        } else {
            value
        };
        let id = text(&value, "Id");
        let name = text(&value, "Name");
        if id.is_empty() || name.is_empty() {
            return Err("网络缺少 ID 或名称".into());
        }
        let ipam = &value["IPAM"];
        let endpoints = match value.get("Containers") {
            Some(Value::Object(items)) => Some(
                items
                    .iter()
                    .map(|(id, endpoint)| {
                        if !endpoint.is_object() || id.is_empty() {
                            return Err("网络连接信息无效".to_string());
                        }
                        Ok(Endpoint {
                            id: id.clone(),
                            name: text(endpoint, "Name"),
                            ipv4: text(endpoint, "IPv4Address"),
                            ipv6: text(endpoint, "IPv6Address"),
                        })
                    })
                    .collect::<Result<Vec<_>, _>>()?,
            ),
            None | Some(Value::Null) => None,
            _ => return Err("网络连接信息无效".into()),
        };
        networks.insert(
            id.clone(),
            Network {
                id,
                name,
                driver: text(&value, "Driver"),
                scope: text(&value, "Scope"),
                created: text(&value, "Created"),
                ipam_driver: text(ipam, "Driver"),
                subnets: ipam
                    .get("Config")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .map(|range| Subnet {
                        subnet: text(range, "Subnet"),
                        gateway: text(range, "Gateway"),
                        ip_range: text(range, "IPRange"),
                    })
                    .collect(),
                endpoints,
                internal: flag(&value, "Internal"),
                ipv6: flag(&value, "EnableIPv6"),
                attachable: flag(&value, "Attachable"),
                ingress: flag(&value, "Ingress"),
                options: map(&value, "Options"),
                labels: map(&value, "Labels"),
            },
        );
    }
    let mut networks = networks.into_values().collect::<Vec<_>>();
    networks.sort_by(|a, b| a.name.cmp(&b.name).then(a.id.cmp(&b.id)));
    Ok(networks)
}
// Podman exposes its native NetworkInspectReport even with `--format '{{json .}}'`.
// Normalize that report without treating missing endpoint metadata as an empty map.
fn normalize_podman(value: Value) -> Result<Value, String> {
    let endpoints = match value.get("containers") {
        Some(Value::Object(items)) => {
            let mut endpoints = serde_json::Map::new();
            for (id, endpoint) in items {
                if !endpoint.is_object() {
                    return Err("网络连接信息无效".into());
                }
                let addresses = endpoint
                    .get("interfaces")
                    .and_then(Value::as_object)
                    .into_iter()
                    .flatten()
                    .flat_map(|(_, interface)| {
                        interface
                            .get("subnets")
                            .and_then(Value::as_array)
                            .into_iter()
                            .flatten()
                    })
                    .filter_map(|subnet| subnet.get("ipnet").and_then(Value::as_str))
                    .collect::<Vec<_>>();
                endpoints.insert(id.clone(), serde_json::json!({
                    "Name": text(endpoint, "name"),
                    "IPv4Address": addresses.iter().filter(|address| !address.contains(':')).copied().collect::<Vec<_>>().join(", "),
                    "IPv6Address": addresses.iter().filter(|address| address.contains(':')).copied().collect::<Vec<_>>().join(", "),
                }));
            }
            Value::Object(endpoints)
        }
        None | Some(Value::Null) => Value::Null,
        _ => return Err("网络连接信息无效".into()),
    };
    let ranges = value.get("subnets").and_then(Value::as_array).into_iter().flatten().map(|range| {
        let lease = &range["lease_range"];
        let allocation = [text(lease, "start_ip"), text(lease, "end_ip")].into_iter().filter(|ip| !ip.is_empty()).collect::<Vec<_>>().join(" – ");
        serde_json::json!({"Subnet": text(range, "subnet"), "Gateway": text(range, "gateway"), "IPRange": allocation})
    }).collect::<Vec<_>>();
    Ok(serde_json::json!({
        "Id": value["id"], "Name": value["name"], "Driver": value["driver"], "Created": value["created"],
        "IPAM": {"Driver": value["ipam_options"]["driver"], "Config": ranges},
        "Containers": endpoints, "Internal": value["internal"], "EnableIPv6": value["ipv6_enabled"],
        "Options": value["options"], "Labels": value["labels"],
    }))
}
/// Options for a user-defined bridge network. Empty IPAM fields let the engine allocate them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NetworkCreate {
    /// Network name.
    pub name: String,
    /// Optional IPv4 CIDR.
    pub subnet: String,
    /// Optional IPv4 gateway in that subnet.
    pub gateway: String,
    /// Disable external connectivity.
    pub internal: bool,
    /// Ask the engine to enable and allocate IPv6.
    pub ipv6: bool,
}
impl NetworkCreate {
    /// Validate form input before creating a command or starting an operation.
    pub fn validate(&self) -> Result<(), String> {
        super::validate_name(&self.name).map_err(|_| {
            "名称需以字母或数字开头，只能包含字母、数字、下划线、点和连字符".to_string()
        })?;
        let subnet = if self.subnet.is_empty() {
            None
        } else {
            let (address, prefix) = self
                .subnet
                .split_once('/')
                .ok_or("子网请输入 IPv4 CIDR，例如 172.28.0.0/16")?;
            let address = address
                .parse::<std::net::Ipv4Addr>()
                .map_err(|_| "子网请输入有效的 IPv4 地址")?;
            let prefix = prefix
                .parse::<u32>()
                .ok()
                .filter(|p| *p <= 32)
                .ok_or("子网前缀长度必须在 0 到 32 之间")?;
            let mask = u32::MAX.checked_shl(32 - prefix).unwrap_or(0);
            if u32::from(address) & !mask != 0 {
                return Err("子网地址必须是网段起始地址".into());
            }
            Some((u32::from(address), mask))
        };
        if !self.gateway.is_empty() {
            let (network, mask) = subnet.ok_or("指定网关时也需要填写子网")?;
            let IpAddr::V4(gateway) = self
                .gateway
                .parse::<IpAddr>()
                .map_err(|_| "请输入有效的 IPv4 网关")?
            else {
                return Err("网关需要与 IPv4 子网匹配".into());
            };
            if u32::from(gateway) & mask != network {
                return Err("网关需要位于指定子网内".into());
            }
        }
        Ok(())
    }
    pub(super) fn command(&self, runtime: &str) -> Result<Command, BuildError> {
        self.validate().map_err(|_| BuildError::Empty)?;
        let mut args = vec![
            runtime.to_owned(),
            "network".into(),
            "create".into(),
            "--driver".into(),
            "bridge".into(),
        ];
        for (flag, value) in [("--subnet", &self.subnet), ("--gateway", &self.gateway)] {
            if !value.is_empty() {
                args.extend([flag.into(), value.clone()]);
            }
        }
        if self.internal {
            args.push("--internal".into());
        }
        if self.ipv6 {
            args.push("--ipv6".into());
        }
        args.push(self.name.clone());
        Command::new(args)
    }
}
pub(super) fn target_command(
    runtime: &str,
    verb: &str,
    id: &str,
    container: Option<&str>,
) -> Result<Command, BuildError> {
    let mut args = vec![runtime, "network", verb, id];
    if let Some(container) = container {
        args.push(container);
    }
    for target in args.iter().skip(3) {
        validate_target(target)?;
        if target.chars().any(char::is_whitespace) {
            return Err(BuildError::Empty);
        }
    }
    Command::new(args)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_ranges_and_external_endpoints_and_preserves_unknown() {
        let items = parse_networks(r#"[{"Id":"net1","Name":"app","Driver":"bridge","EnableIPv6":true,"IPAM":{"Driver":"default","Config":[{"Subnet":"172.28.0.0/16","Gateway":"172.28.0.1"},{"Subnet":"fd00::/64"}]},"Containers":{"container1":{"Name":"api","IPv4Address":"172.28.0.2/16","IPv6Address":"fd00::2/64"}},"Labels":{"com.docker.compose.project":"app"}}]"#).unwrap();
        assert_eq!(items[0].subnets.len(), 2);
        assert_eq!(items[0].endpoints.as_ref().unwrap()[0].ipv6, "fd00::2/64");
        assert_eq!(items[0].labels["com.docker.compose.project"], "app");
        assert!(items[0].can_connect());
        assert!(
            Network {
                driver: "macvlan".into(),
                ..Default::default()
            }
            .can_connect()
        );
        assert!(
            !Network {
                driver: "host".into(),
                ..Default::default()
            }
            .can_connect()
        );
        assert!(
            !Network {
                driver: "bridge".into(),
                ingress: true,
                ..Default::default()
            }
            .can_connect()
        );
        assert!(
            parse_networks(r#"{"Id":"n","Name":"app"}"#).unwrap()[0]
                .endpoints
                .is_none()
        );
        assert!(parse_networks(r#"{"Id":"n","Name":"app","Containers":[]}"#).is_err());
        assert!(parse_networks(r#"{"Id":"n","Name":"app","Containers":{"a":null}}"#).is_err());
        assert!(parse_networks("{}").is_err());
    }
    #[test]
    fn accepts_podman_native_report_without_losing_container_addresses() {
        let networks = parse_networks(r#"{"id":"podman-id","name":"app","driver":"bridge","ipv6_enabled":true,"internal":false,"subnets":[{"subnet":"10.89.0.0/24","gateway":"10.89.0.1"}],"containers":{"container-id":{"name":"api","interfaces":{"eth0":{"subnets":[{"ipnet":"10.89.0.2/24"},{"ipnet":"fd00::2/64"}]}}}},"ipam_options":{"driver":"host-local"}}"#).unwrap();
        assert_eq!(networks[0].subnets[0].gateway, "10.89.0.1");
        assert_eq!(networks[0].ipam_driver, "host-local");
        let endpoints = networks[0].endpoints.as_ref().unwrap();
        assert_eq!(endpoints[0].id, "container-id");
        assert_eq!(endpoints[0].ipv4, "10.89.0.2/24");
        assert_eq!(endpoints[0].ipv6, "fd00::2/64");
        assert!(
            parse_networks(r#"{"id":"n","name":"old-podman"}"#).unwrap()[0]
                .endpoints
                .is_none()
        );
    }
    #[test]
    fn network_commands_preserve_literal_targets_and_reject_options() {
        use super::super::{Action, Page, inspect, list};
        assert_eq!(
            list("podman", Page::Networks).line(),
            "podman network ls --format '{{.Name}}'"
        );
        assert!(
            inspect("docker", Page::Networks, &["app-net".into()])
                .unwrap()
                .line()
                .contains("network inspect")
        );
        for target in ["", "--force", "bad\nname"] {
            assert!(
                Action::RemoveNetwork(target.into())
                    .command("docker")
                    .is_err()
            );
            assert!(
                Action::ConnectNetwork {
                    network: "net-id".into(),
                    container: target.into()
                }
                .command("docker")
                .is_err()
            );
            assert!(
                Action::DisconnectNetwork {
                    network: target.into(),
                    container: "container-id".into()
                }
                .command("docker")
                .is_err()
            );
        }
        let command = Action::ConnectNetwork {
            network: "net;touch$marker".into(),
            container: "container-id".into(),
        }
        .command("docker")
        .unwrap();
        assert!(command.line().contains("'net;touch$marker'"));
        assert!(!command.line().contains("--force"));
    }
    #[test]
    fn creation_validates_ipam_and_default_networks_are_protected() {
        let mut options = NetworkCreate {
            name: "app-net".into(),
            subnet: "172.28.0.0/16".into(),
            gateway: "172.28.0.1".into(),
            internal: true,
            ipv6: true,
        };
        assert!(options.validate().is_ok());
        let line = options.command("docker").unwrap().line();
        assert!(line.contains(
            "--driver bridge --subnet 172.28.0.0/16 --gateway 172.28.0.1 --internal --ipv6 app-net"
        ));
        options.gateway = "172.29.0.1".into();
        assert!(options.validate().is_err());
        options.gateway.clear();
        options.subnet = "172.28.1.1/16".into();
        assert!(options.validate().is_err());
        options.subnet.clear();
        options.name = "--bad".into();
        assert!(options.validate().is_err());
        for name in ["bridge", "host", "none", "podman"] {
            assert!(
                Network {
                    name: name.into(),
                    ..Default::default()
                }
                .protected()
            );
        }
        assert!(
            Network {
                ingress: true,
                ..Default::default()
            }
            .protected()
        );
        assert!(
            !Network {
                driver: "overlay".into(),
                ..Default::default()
            }
            .can_connect()
        );
    }
}
