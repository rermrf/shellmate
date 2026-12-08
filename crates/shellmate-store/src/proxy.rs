//! Default SSH transport preferences; host overrides live with the host.
use crate::{HostStore, Result, StoreError};
use shellmate_core::ProxyConfig;
const KEY: &str = "ssh.default_proxy";
impl HostStore {
    pub fn ssh_proxy(&self) -> Result<ProxyConfig> {
        let Some(value) = self.setting(KEY)? else {
            return Ok(ProxyConfig::Direct);
        };
        let config: ProxyConfig = serde_json::from_str(&value)
            .map_err(|_| StoreError::Corrupt("默认 SSH 代理配置无效".into()))?;
        config
            .effective(&ProxyConfig::Inherit)
            .map_err(StoreError::Corrupt)?;
        Ok(config)
    }
    pub fn set_ssh_proxy(&mut self, config: &ProxyConfig) -> Result<()> {
        config
            .effective(&ProxyConfig::Inherit)
            .map_err(StoreError::Corrupt)?;
        self.set_setting(
            KEY,
            &serde_json::to_string(config).map_err(|e| StoreError::Corrupt(e.to_string()))?,
        )
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use shellmate_core::{Host, ProxyEndpoint, ProxyKind};
    #[test]
    fn default_and_host_override_survive_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("proxy.db");
        let mut db = HostStore::open(&path).unwrap();
        assert_eq!(db.ssh_proxy().unwrap(), ProxyConfig::Direct);
        db.set_ssh_proxy(&ProxyConfig::System).unwrap();
        let mut host = Host::new("test", "target");
        host.proxy = ProxyConfig::Custom {
            endpoint: ProxyEndpoint {
                kind: ProxyKind::Socks5,
                host: "::1".into(),
                port: 1080,
            },
        };
        db.save_host(&host).unwrap();
        drop(db);
        let db = HostStore::open(&path).unwrap();
        assert_eq!(db.ssh_proxy().unwrap(), ProxyConfig::System);
        assert_eq!(db.hosts().unwrap()[0].proxy, host.proxy);
    }
    #[test]
    fn invalid_default_is_an_error_not_a_direct_fallback() {
        let mut db = HostStore::open_in_memory().unwrap();
        assert!(db.set_ssh_proxy(&ProxyConfig::Inherit).is_err());
        db.set_setting(KEY, "broken").unwrap();
        assert!(db.ssh_proxy().is_err());
    }
}
