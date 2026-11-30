//! Durable terminal identity. Runtime references still identify one live connection.
use serde::{Deserialize, Serialize};
use shellmate_core::Host;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Resource {
    pub id: String,
    pub source: Source,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Source {
    Local,
    Host { host_id: String, connection: String },
    Quick { spec: String, connection: String },
}

impl Resource {
    pub fn local(id: String) -> Self {
        Self {
            id,
            source: Source::Local,
        }
    }
    pub fn remote(id: String, host: &Host, saved: bool) -> Self {
        let connection = connection_key(host);
        let source = if saved {
            Source::Host {
                host_id: host.id.to_string(),
                connection,
            }
        } else {
            Source::Quick {
                spec: crate::restore::snapshot::quick_spec(host).unwrap_or_default(),
                connection,
            }
        };
        Self { id, source }
    }
    pub fn matches_host(&self, host: &Host) -> bool {
        match &self.source {
            Source::Local => false,
            Source::Host {
                host_id,
                connection,
            } => host.id.as_str() == host_id && connection_key(host) == *connection,
            Source::Quick { connection, .. } => connection_key(host) == *connection,
        }
    }
    pub fn local_source(&self) -> bool {
        matches!(self.source, Source::Local)
    }
}

// Deliberately excludes display names and credentials; changing the destination
// or login cannot silently reuse an old conversation association.
fn connection_key(host: &Host) -> String {
    serde_json::json!({
        "protocol": host.protocol.label(), "address": host.addr,
        "port": host.port, "user": host.user,
        "jump": host.jump.iter().map(|id| id.as_str()).collect::<Vec<_>>()
    })
    .to_string()
}
