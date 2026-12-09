//! Resource relationships include stopped containers; missing inspect data is never "unused".
use shellmate_monitor::docker::{Container, DockerView, resources::Network};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Filter {
    #[default]
    All,
    Used,
    Unused,
}
impl Filter {
    pub fn accepts(self, usage: &Usage<'_>) -> bool {
        match self {
            Self::All => true,
            Self::Used => usage.count() > 0,
            Self::Unused => usage.removable(),
        }
    }
}

pub(super) struct Usage<'a> {
    pub containers: Vec<&'a Container>,
    pub known: bool,
    pub external: usize,
}
impl Usage<'_> {
    pub fn count(&self) -> usize {
        self.containers.len() + self.external
    }
    pub fn label(&self) -> String {
        if !self.known {
            return format!("{} 个容器 · 引用未完整读取", self.count());
        }
        if self.count() == 0 {
            "未使用".into()
        } else {
            format!("{} 个容器引用", self.count())
        }
    }
    pub fn removable(&self) -> bool {
        self.known && self.count() == 0
    }
}

pub(super) fn same_image(a: &str, b: &str) -> bool {
    a.strip_prefix("sha256:").unwrap_or(a) == b.strip_prefix("sha256:").unwrap_or(b)
}

pub(super) fn image_usage<'a>(view: &'a DockerView, id: &str) -> Usage<'a> {
    usage(view, |c| {
        c.resources
            .as_ref()
            .is_some_and(|r| same_image(&r.image_id, id))
    })
}
pub(super) fn volume_usage<'a>(view: &'a DockerView, name: &str) -> Usage<'a> {
    usage(view, |c| {
        c.resources.as_ref().is_some_and(|r| {
            r.mounts
                .iter()
                .any(|m| m.kind == "volume" && m.name == name)
        })
    })
}
fn usage(view: &DockerView, matches: impl Fn(&Container) -> bool) -> Usage<'_> {
    Usage {
        containers: view.containers.iter().filter(|c| matches(c)).collect(),
        known: view.error.is_none() && view.containers.iter().all(|c| c.resources.is_some()),
        external: 0,
    }
}

/// Include configured networks of stopped containers and engine-only endpoints.
pub(super) fn network_usage<'a>(view: &'a DockerView, network: &Network) -> Usage<'a> {
    let endpoints = network.endpoints.as_deref().unwrap_or_default();
    Usage {
        containers: view
            .containers
            .iter()
            .filter(|c| network_has_container(network, c))
            .collect(),
        known: view.error.is_none()
            && network.endpoints.is_some()
            && view
                .containers
                .iter()
                .all(|c| c.resources.as_ref().is_some_and(|r| r.networks.is_some())),
        external: endpoints
            .iter()
            .filter(|endpoint| !view.containers.iter().any(|c| c.id == endpoint.id))
            .count(),
    }
}
pub(super) fn network_has_container(network: &Network, container: &Container) -> bool {
    network
        .endpoints
        .as_ref()
        .is_some_and(|endpoints| endpoints.iter().any(|endpoint| endpoint.id == container.id))
        || container
            .resources
            .as_ref()
            .and_then(|r| r.networks.as_ref())
            .is_some_and(|names| names.contains(&network.name))
        || container.networks.iter().any(|n| n.name == network.name)
}

/// Revalidate the displayed selection when a dialog is submitted.
pub(super) fn validate_network_action(
    view: &DockerView,
    action: &shellmate_monitor::docker::resources::Action,
) -> Result<(), String> {
    use shellmate_monitor::docker::resources::Action;
    let id = match action {
        Action::RemoveNetwork(id) => id,
        Action::ConnectNetwork { network, .. } | Action::DisconnectNetwork { network, .. } => {
            network
        }
        _ => return Ok(()),
    };
    if view.error.is_some() || view.resources.networks.error.is_some() {
        return Err("网络或容器信息读取失败，请刷新后重试".into());
    }
    let network = view
        .resources
        .networks
        .items
        .as_ref()
        .and_then(|items| items.iter().find(|n| &n.id == id))
        .ok_or("网络已变化，请刷新后重试")?;
    match action {
        Action::RemoveNetwork(_)
            if network.protected() || !network_usage(view, network).removable() =>
        {
            Err("默认网络不能删除；其他网络需要无容器引用且连接信息完整".into())
        }
        Action::ConnectNetwork { container, .. } | Action::DisconnectNetwork { container, .. } => {
            if !network.can_connect() {
                return Err("此网络不支持在这里连接或断开容器".into());
            }
            let container = view
                .containers
                .iter()
                .find(|c| &c.id == container)
                .ok_or("容器已变化，请刷新后重试")?;
            if network.endpoints.is_none()
                || container
                    .resources
                    .as_ref()
                    .is_none_or(|r| r.networks.is_none())
            {
                return Err("容器网络信息不完整，请刷新后重试".into());
            }
            let connected = network_has_container(network, container);
            if matches!(action, Action::ConnectNetwork { .. }) == connected {
                return Err("容器的网络连接已变化，请刷新后重试".into());
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use shellmate_monitor::docker::{
        ContainerState,
        resources::{ContainerResources, Mount},
    };
    #[test]
    fn stopped_containers_hold_images_and_volumes_and_missing_inspect_is_unknown() {
        let mut view = crate::monitor::demo::containers();
        view.containers.truncate(1);
        let c = &mut view.containers[0];
        c.state = ContainerState::Exited;
        c.resources = Some(ContainerResources {
            image_id: "sha256:test".into(),
            networks: Some(vec![]),
            mounts: vec![Mount {
                kind: "volume".into(),
                name: "db".into(),
                ..Default::default()
            }],
        });
        assert!(!image_usage(&view, "sha256:test").removable());
        assert!(!image_usage(&view, "test").removable());
        assert!(!volume_usage(&view, "db").removable());
        assert!(volume_usage(&view, "other").removable());
        view.containers[0].resources = None;
        assert!(!volume_usage(&view, "other").removable());
        assert!(!Filter::Unused.accepts(&image_usage(&view, "other")));
        view.containers.clear();
        view.error = Some("offline".into());
        assert!(!volume_usage(&view, "other").removable());
    }
    #[test]
    fn network_usage_keeps_stopped_references_and_unlisted_endpoints() {
        use shellmate_monitor::docker::resources::{Endpoint, Network};
        let mut view = crate::monitor::demo::containers();
        view.containers.truncate(1);
        view.containers[0].state = ContainerState::Exited;
        view.containers[0].networks.clear();
        view.containers[0].resources.as_mut().unwrap().networks = Some(vec!["app".into()]);
        let mut network = Network {
            name: "app".into(),
            endpoints: Some(vec![]),
            ..Default::default()
        };
        assert_eq!(network_usage(&view, &network).count(), 1);
        assert!(!network_usage(&view, &network).removable());
        network.name = "other".into();
        assert!(network_usage(&view, &network).removable());
        network.endpoints = Some(vec![Endpoint {
            id: "unlisted".into(),
            ..Default::default()
        }]);
        assert_eq!(network_usage(&view, &network).external, 1);
        assert!(!network_usage(&view, &network).removable());
        network.endpoints = None;
        assert!(!network_usage(&view, &network).removable());
        network.endpoints = Some(vec![]);
        view.containers[0].resources.as_mut().unwrap().networks = None;
        assert!(!network_usage(&view, &network).removable());
    }

    #[test]
    fn network_actions_revalidate_identity_references_and_read_errors() {
        use shellmate_monitor::docker::resources::{Action, Network};
        let mut view = crate::monitor::demo::containers();
        view.containers.truncate(1);
        let container = view.containers[0].id.clone();
        let network = Network {
            id: "net-id".into(),
            name: "app".into(),
            driver: "bridge".into(),
            endpoints: Some(vec![]),
            ..Default::default()
        };
        std::sync::Arc::make_mut(&mut view.resources).networks.items = Some(vec![network]);
        let remove = Action::RemoveNetwork("net-id".into());
        let connect = Action::ConnectNetwork {
            network: "net-id".into(),
            container: container.clone(),
        };
        let disconnect = Action::DisconnectNetwork {
            network: "net-id".into(),
            container,
        };
        assert!(validate_network_action(&view, &remove).is_ok());
        assert!(validate_network_action(&view, &connect).is_ok());
        assert!(validate_network_action(&view, &disconnect).is_err());
        view.containers[0].resources.as_mut().unwrap().networks = Some(vec!["app".into()]);
        assert!(validate_network_action(&view, &remove).is_err());
        assert!(validate_network_action(&view, &connect).is_err());
        assert!(validate_network_action(&view, &disconnect).is_ok());
        std::sync::Arc::make_mut(&mut view.resources).networks.error = Some("offline".into());
        assert!(validate_network_action(&view, &disconnect).is_err());
        std::sync::Arc::make_mut(&mut view.resources).networks.error = None;
        std::sync::Arc::make_mut(&mut view.resources)
            .networks
            .items
            .as_mut()
            .unwrap()[0]
            .id = "replacement".into();
        assert!(validate_network_action(&view, &disconnect).is_err());
        assert!(validate_network_action(&view, &remove).is_err());
    }
}
