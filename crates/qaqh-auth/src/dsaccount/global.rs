
use std::sync::OnceLock;

use crate::dsaccount::client::DsClientConfig;
use crate::dsaccount::manager::DsAccountManager;
use crate::dsaccount::store::AccountStore;

static MANAGER: OnceLock<DsAccountManager> = OnceLock::new();

pub fn install_manager(manager: DsAccountManager) -> bool {
    MANAGER.set(manager).is_ok()
}

pub fn install_default() -> bool {
    install_manager(DsAccountManager::new(
        AccountStore::default_location(),
        DsClientConfig::default(),
    ))
}

pub fn manager() -> Option<&'static DsAccountManager> {
    MANAGER.get()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn install_is_first_one_wins() {
        let dir = TempDir::new().expect("tempdir");
        let config = DsClientConfig::default();
        let first =
            DsAccountManager::new(AccountStore::new(dir.path().join("a.json")), config.clone());

        let installed = install_manager(first);
        if installed {
            assert!(!install_manager(DsAccountManager::new(
                AccountStore::new(dir.path().join("b.json")),
                config,
            )));
            assert!(manager().is_some());
            assert_eq!(
                manager().expect("已装配").store().path(),
                dir.path().join("a.json")
            );
        } else {

            assert!(manager().is_some());
        }
    }
}
