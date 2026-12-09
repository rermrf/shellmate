//! Image, volume and network inventories. IDs identify images; tags are mutable references.
mod networks;
pub use networks::{Endpoint, Network, NetworkCreate, Subnet, parse_networks};

use crate::commands::{BuildError, Command};
use serde_json::Value;
use std::collections::BTreeMap;

/// Resource sub-page, also used to select the inventory to collect.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Page {
    /// Container list and live statistics.
    #[default]
    Containers,
    /// Image identities, tags and metadata.
    Images,
    /// Named and anonymous volumes.
    Volumes,
    /// Container networks.
    Networks,
}
impl Page {
    /// Monitor focus needed for this resource page.
    pub fn focus(self) -> crate::Focus {
        match self {
            Self::Containers => crate::Focus::Docker,
            Self::Images => crate::Focus::DockerImages,
            Self::Volumes => crate::Focus::DockerVolumes,
            Self::Networks => crate::Focus::DockerNetworks,
        }
    }
}

/// One image identity, possibly addressed by several mutable tags.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Image {
    /// Full image identity returned by the engine.
    pub id: String,
    /// Sorted unique tags; empty for untagged images.
    pub tags: Vec<String>,
    /// Repository digests.
    pub digests: Vec<String>,
    /// Engine-reported creation timestamp; empty if unavailable.
    pub created: String,
    /// Logical image size in bytes, not reclaimable disk space.
    pub size: Option<u64>,
    /// Operating system and CPU architecture.
    pub platform: String,
}
impl Image {
    /// Display label; tags do not replace the immutable identity.
    pub fn name(&self) -> &str {
        self.tags
            .first()
            .map(String::as_str)
            .unwrap_or("未标记镜像")
    }
}
/// Volume metadata in the engine namespace.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Volume {
    /// Resource name as reported by the engine.
    pub name: String,
    /// Storage driver.
    pub driver: String,
    /// Engine-reported creation timestamp; empty if unavailable.
    pub created: String,
    /// Path on the engine host or VM, not necessarily on this computer.
    pub mountpoint: String,
    /// Local or global scope.
    pub scope: String,
    /// Labels, including Compose ownership when present.
    pub labels: BTreeMap<String, String>,
}
/// A container mount; bind mounts are distinct from volumes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Mount {
    /// Mount type, such as volume, bind or tmpfs.
    pub kind: String,
    /// Resource name as reported by the engine.
    pub name: String,
    /// Source path on the engine host.
    pub source: String,
    /// Mount path inside the container.
    pub destination: String,
    /// Whether the container can write to the mount.
    pub writable: bool,
}
/// References read from container inspect, including stopped containers.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ContainerResources {
    /// Image identity used when the container was created.
    pub image_id: String,
    /// All mounts, including bind mounts.
    pub mounts: Vec<Mount>,
    /// Configured network names, including stopped containers; None means unknown.
    pub networks: Option<Vec<String>>,
}
/// Last complete inventory and any error from the newest read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Inventory<T> {
    /// None before the first successful read; an empty vector is a known empty list.
    pub items: Option<Vec<T>>,
    /// Latest failure; does not discard a previous complete list.
    pub error: Option<String>,
}
impl<T> Default for Inventory<T> {
    fn default() -> Self {
        Self {
            items: None,
            error: None,
        }
    }
}
impl<T> Inventory<T> {
    /// Apply an entire successful result, or retain old data on error.
    pub fn update(&mut self, result: Result<Vec<T>, String>) {
        match result {
            Ok(items) => {
                self.items = Some(items);
                self.error = None;
            }
            Err(error) => self.error = Some(error),
        }
    }
}
/// Independently collected image, volume and network inventories.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Resources {
    /// Image list, loaded only when requested.
    pub images: Inventory<Image>,
    /// Volume list, loaded only when requested.
    pub volumes: Inventory<Volume>,
    /// Network list, loaded only when requested.
    pub networks: Inventory<Network>,
}

fn text(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .into()
}
fn strings(value: &Value, key: &str) -> Vec<String> {
    let mut result = value
        .get(key)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|s| !s.is_empty() && !s.starts_with("<none>"))
        .map(str::to_owned)
        .collect::<Vec<_>>();
    result.sort();
    result.dedup();
    result
}
pub(crate) fn objects(text: &str) -> Result<Vec<Value>, String> {
    if text.trim().is_empty() {
        return Ok(Vec::new());
    }
    if let Ok(value) = serde_json::from_str::<Value>(text) {
        return match value {
            Value::Object(_) => Ok(vec![value]),
            Value::Array(items) if items.iter().all(Value::is_object) => Ok(items),
            _ => Err("容器引擎返回了无效的资源列表".into()),
        };
    }
    let mut values = Vec::new();
    for line in text.lines().filter(|line| !line.trim().is_empty()) {
        let value: Value = serde_json::from_str(line)
            .map_err(|_| "容器引擎返回了无法识别的资源数据".to_string())?;
        match value {
            Value::Object(_) => values.push(value),
            Value::Array(items) if items.iter().all(Value::is_object) => values.extend(items),
            _ => return Err("容器引擎返回了无效的资源列表".into()),
        }
    }
    Ok(values)
}
/// Parse inspect objects and deduplicate by image identity.
pub fn parse_images(output: &str) -> Result<Vec<Image>, String> {
    let mut images = BTreeMap::new();
    for value in objects(output)? {
        let id = text(&value, "Id");
        if id.is_empty() {
            return Err("镜像缺少 ID".into());
        }
        images.insert(
            id.clone(),
            Image {
                id,
                tags: strings(&value, "RepoTags"),
                digests: strings(&value, "RepoDigests"),
                created: text(&value, "Created"),
                size: value.get("Size").and_then(Value::as_u64),
                platform: [text(&value, "Os"), text(&value, "Architecture")]
                    .into_iter()
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
                    .join("/"),
            },
        );
    }
    let mut images = images.into_values().collect::<Vec<_>>();
    images.sort_by(|a, b| a.name().cmp(b.name()).then(a.id.cmp(&b.id)));
    Ok(images)
}
/// Parse inspect objects and deduplicate by volume name.
pub fn parse_volumes(output: &str) -> Result<Vec<Volume>, String> {
    let mut volumes = BTreeMap::new();
    for value in objects(output)? {
        let name = text(&value, "Name");
        if name.is_empty() {
            return Err("数据卷缺少名称".into());
        }
        volumes.insert(
            name.clone(),
            Volume {
                name,
                driver: text(&value, "Driver"),
                created: text(&value, "CreatedAt"),
                mountpoint: text(&value, "Mountpoint"),
                scope: text(&value, "Scope"),
                labels: value
                    .get("Labels")
                    .and_then(Value::as_object)
                    .into_iter()
                    .flatten()
                    .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.into())))
                    .collect(),
            },
        );
    }
    Ok(volumes.into_values().collect())
}
/// Read container references; absent fields remain unknown, not empty.
pub fn parse_container(value: &Value) -> Option<ContainerResources> {
    let image_id = value.get("image_id")?.as_str()?.to_owned();
    if image_id.is_empty() {
        return None;
    }
    let mounts = value
        .get("mounts")?
        .as_array()?
        .iter()
        .map(|m| {
            let kind = m.get("Type")?.as_str()?.to_string();
            let name = text(m, "Name");
            if kind.is_empty() || (kind == "volume" && name.is_empty()) {
                return None;
            }
            Some(Mount {
                kind,
                name,
                source: text(m, "Source"),
                destination: text(m, "Destination"),
                writable: m.get("RW").and_then(Value::as_bool).unwrap_or(false),
            })
        })
        .collect::<Option<Vec<_>>>()?;
    Some(ContainerResources {
        image_id,
        mounts,
        networks: value
            .get("nets")
            .and_then(Value::as_object)
            .map(|nets| nets.keys().cloned().collect()),
    })
}
/// List resource identities without parsing a human-readable table.
pub fn list(runtime: &str, page: Page) -> Command {
    let args = if page == Page::Images {
        vec![runtime, "image", "ls", "--quiet", "--no-trunc"]
    } else if page == Page::Networks {
        vec![runtime, "network", "ls", "--format", "{{.Name}}"]
    } else {
        vec![runtime, "volume", "ls", "--quiet"]
    };
    Command::new(args).expect("fixed arguments")
}
/// Inspect a bounded batch of resource identities as JSON.
pub fn inspect(runtime: &str, page: Page, ids: &[String]) -> Result<Command, BuildError> {
    let kind = if page == Page::Images {
        "image"
    } else if page == Page::Networks {
        "network"
    } else {
        "volume"
    };
    let mut args = vec![
        runtime.to_owned(),
        kind.into(),
        "inspect".into(),
        "--format".into(),
        "{{json .}}".into(),
    ];
    for id in ids {
        validate_target(id)?;
        args.push(id.clone());
    }
    Command::new(args)
}
fn validate_target(value: &str) -> Result<(), BuildError> {
    if value.is_empty() {
        return Err(BuildError::Empty);
    }
    if value.starts_with('-') {
        return Err(BuildError::LooksLikeOption);
    }
    if value.chars().any(char::is_control) {
        return Err(BuildError::Empty);
    }
    Ok(())
}
fn validate_name(value: &str) -> Result<(), BuildError> {
    if !value.starts_with(|c: char| c.is_ascii_alphanumeric())
        || !value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "_.-".contains(c))
    {
        return Err(BuildError::Empty);
    }
    Ok(())
}
/// An explicit single-resource mutation; never adds force or prune.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    /// A container lifecycle step addressed by immutable container identity.
    Container {
        /// Requested lifecycle command; never force-removes.
        action: crate::commands::ContainerAction,
        /// Complete engine container identity.
        id: String,
    },
    /// Pull a tag or digest using the engine configuration.
    Pull(String),
    /// Create a named volume with the default driver.
    CreateVolume(String),
    /// Remove a tag or image after checking that it still identifies the expected image.
    RemoveImage {
        /// Immutable identity captured when the confirmation opened.
        id: String,
        /// Tag or ID to remove.
        reference: String,
    },
    /// Delete an unused volume.
    RemoveVolume(String),
    /// Create a user-defined bridge network.
    CreateNetwork(NetworkCreate),
    /// Delete an unused network by immutable identity.
    RemoveNetwork(String),
    /// Attach a container by immutable network and container identities.
    ConnectNetwork {
        /// Immutable network identity.
        network: String,
        /// Immutable container identity.
        container: String,
    },
    /// Detach without forcing endpoint removal.
    DisconnectNetwork {
        /// Immutable network identity.
        network: String,
        /// Immutable container identity.
        container: String,
    },
}
impl Action {
    /// Human-readable progress title.
    pub fn title(&self) -> String {
        match self {
            Self::Container { action, .. } => format!("容器 {}", action.verb()),
            Self::Pull(name) => format!("拉取镜像 {name}"),
            Self::CreateVolume(name) => format!("创建数据卷 {name}"),
            Self::RemoveImage { reference, .. } => format!("移除镜像引用 {reference}"),
            Self::RemoveVolume(name) => format!("删除数据卷 {name}"),
            Self::CreateNetwork(options) => format!("创建网络 {}", options.name),
            Self::RemoveNetwork(_) => "删除网络".into(),
            Self::ConnectNetwork { .. } => "连接容器到网络".into(),
            Self::DisconnectNetwork { .. } => "断开容器网络".into(),
        }
    }
    /// Build validated literal arguments for the selected engine.
    pub fn command(&self, runtime: &str) -> Result<Command, BuildError> {
        let (kind, verb, target) = match self {
            Self::Container { action, id } => { validate_target(id)?; return crate::commands::container(runtime, *action, id); },
            Self::Pull(v) => ("image", "pull", v),
            Self::CreateVolume(v) => ("volume", "create", v),
            Self::RemoveImage { reference, .. } => ("image", "rm", reference),
            Self::RemoveVolume(v) => ("volume", "rm", v),
            Self::CreateNetwork(options) => return options.command(runtime),
            Self::RemoveNetwork(id) => return networks::target_command(runtime, "rm", id, None),
            Self::ConnectNetwork { network, container } => {
                return networks::target_command(runtime, "connect", network, Some(container));
            }
            Self::DisconnectNetwork { network, container } => {
                return networks::target_command(runtime, "disconnect", network, Some(container));
            }
        };
        validate_target(target)?;
        if let Self::RemoveImage { id, .. } = self {
            validate_target(id)?;
        }
        if target.chars().any(char::is_whitespace) {
            return Err(BuildError::Empty);
        }
        if matches!(self, Self::CreateVolume(_)) {
            validate_name(target)?;
        }
        Command::new([runtime, kind, verb, target])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn structured_inventory_deduplicates_ids_and_tags_and_keeps_unknown_size() {
        let images=parse_images(r#"[{"Id":"sha256:a","RepoTags":["app:latest","app:v1","app:v1"],"Size":123,"Os":"linux","Architecture":"arm64"},{"Id":"sha256:b","RepoTags":null}]"#).unwrap();
        assert_eq!(images.len(), 2);
        let image = images.iter().find(|i| i.id == "sha256:a").unwrap();
        assert_eq!(image.tags, ["app:latest", "app:v1"]);
        assert_eq!(image.platform, "linux/arm64");
        assert!(
            images
                .iter()
                .find(|i| i.id == "sha256:b")
                .unwrap()
                .size
                .is_none()
        );
        assert!(parse_images("warning: permission denied").is_err());
        assert!(parse_images("{}").is_err());
    }
    #[test]
    fn volume_metadata_and_container_mounts_are_separate() {
        let volumes=parse_volumes(r#"{"Name":"db","Driver":"local","Mountpoint":"/var/lib/docker/volumes/db/_data","Labels":{"com.docker.compose.project":"app"}}"#).unwrap();
        assert_eq!(volumes[0].labels["com.docker.compose.project"], "app");
        let refs=parse_container(&serde_json::json!({"image_id":"sha256:a","mounts":[{"Type":"volume","Name":"db","Destination":"/data","RW":false},{"Type":"bind","Source":"/srv/app","Destination":"/app","RW":true}]})).unwrap();
        assert!(!refs.mounts[0].writable);
        assert_eq!(refs.mounts[1].kind, "bind");
        assert!(parse_container(&serde_json::json!({})).is_none());
    }
    #[test]
    fn errors_preserve_inventory_without_claiming_empty() {
        let mut list = Inventory::default();
        list.update(Ok(vec![1]));
        list.update(Err("offline".into()));
        assert_eq!(list.items, Some(vec![1]));
        assert_eq!(list.error.as_deref(), Some("offline"));
        list.update(Ok(vec![]));
        assert_eq!(list.items, Some(vec![]));
        assert!(list.error.is_none());
    }
    #[test]
    fn mutations_use_literal_arguments_and_never_force() {
        for action in [
            Action::Pull("registry:5000/app:latest".into()),
            Action::CreateVolume("db-data".into()),
            Action::RemoveVolume("db-data".into()),
            Action::RemoveImage {
                id: "sha256:a".into(),
                reference: "app:v1".into(),
            },
        ] {
            let words = action.command("/path/docker").unwrap();
            assert!(!words.argv().iter().any(|w| w == "-f" || w == "--force"));
        }
        for target in ["", "--all", "a\nb", "with space"] {
            assert!(Action::Pull(target.into()).command("docker").is_err());
            assert!(
                Action::RemoveVolume(target.into())
                    .command("docker")
                    .is_err()
            );
        }
        assert!(
            Action::CreateVolume("a;touch".into())
                .command("docker")
                .is_err()
        );
    }
}
