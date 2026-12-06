
use std::collections::BTreeMap;
use std::sync::Mutex;

use qaqh_protocol::{ClientCredential, ClientHello, HandshakeRejectReason, RpcError};
use tokio::sync::watch;

use super::error::denied;
use super::lock;
use super::now_ms;

pub(crate) type DeviceKey = String;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Scope {

    Owner,

    Device,
}

#[derive(Debug, Clone)]
pub(crate) struct ConnectionIdentity {

    pub(crate) device: DeviceKey,

    pub(crate) device_id: String,

    pub(crate) scope: Scope,

    pub(crate) client_instance_id: String,

    pub(crate) revoked: watch::Receiver<bool>,
}

impl ConnectionIdentity {

    pub(crate) fn require_owner(&self, action: &str) -> Result<(), RpcError> {
        match self.scope {
            Scope::Owner => Ok(()),
            Scope::Device => Err(denied(format!(
                "`{action}` 属于管理面能力，需要主设备作用域（当前为已配对设备）"
            ))),
        }
    }

    pub(crate) fn is_revoked(&self) -> bool {
        *self.revoked.borrow()
    }
}

#[derive(Debug, Clone)]
pub(crate) struct DeviceSnapshot {

    pub(crate) device_id: String,

    pub(crate) key: DeviceKey,

    pub(crate) label: String,

    pub(crate) revoked: bool,

    pub(crate) paired_at_ms: u64,
}

struct DeviceRecord {
    id: String,
    scope: Scope,
    label: String,
    paired_at_ms: u64,
    revoker: watch::Sender<bool>,
    revoked: bool,
}

struct TableInner {
    os_user: String,
    devices: BTreeMap<DeviceKey, DeviceRecord>,
    next_device_id: u64,
}

pub(crate) struct IdentityTable {
    inner: Mutex<TableInner>,
}

impl IdentityTable {

    pub(crate) fn new(os_user: impl Into<String>) -> Self {
        Self {
            inner: Mutex::new(TableInner {
                os_user: os_user.into(),
                devices: BTreeMap::new(),
                next_device_id: 0,
            }),
        }
    }

    pub(crate) fn os_user(&self) -> String {
        lock(&self.inner).os_user.clone()
    }

    pub(crate) fn local_owner(&self, client_instance_id: &str) -> ConnectionIdentity {
        let mut inner = lock(&self.inner);
        let user = inner.os_user.clone();
        let key = format!("os:{user}");
        if !inner.devices.contains_key(&key) {
            let (revoker, _) = watch::channel(false);
            let id = inner.next_device_id;
            inner.next_device_id += 1;
            inner.devices.insert(
                key.clone(),
                DeviceRecord {
                    id: format!("dev-{id:04}"),
                    scope: Scope::Owner,
                    label: "local-os-user".to_string(),
                    paired_at_ms: now_ms(),
                    revoker,
                    revoked: false,
                },
            );
        }
        let record = inner.devices.get(&key).expect("owner device row exists");
        ConnectionIdentity {
            device: key,
            device_id: record.id.clone(),
            scope: record.scope,
            client_instance_id: client_instance_id.to_string(),
            revoked: record.revoker.subscribe(),
        }
    }

    pub(crate) fn register_device_digest(
        &self,
        digest: &str,
        device_id: &str,
        label: &str,
        scope: Scope,
        paired_at_ms: u64,
    ) -> DeviceKey {
        let key = format!("device-digest:{digest}");
        let mut inner = lock(&self.inner);
        if let Some(record) = inner.devices.get_mut(&key) {
            record.id = device_id.to_string();
            record.label = label.to_string();
            record.scope = scope;
            return key;
        }
        let (revoker, _) = watch::channel(false);
        inner.devices.insert(
            key.clone(),
            DeviceRecord {
                id: device_id.to_string(),
                scope,
                label: label.to_string(),
                paired_at_ms,
                revoker,
                revoked: false,
            },
        );
        key
    }

    pub(crate) fn revoke_device_with_key(&self, device_id: &str) -> Option<DeviceKey> {
        let mut inner = lock(&self.inner);
        let (key, record) = inner
            .devices
            .iter_mut()
            .find(|(_, record)| record.id == device_id)?;
        record.revoked = true;
        record.revoker.send_replace(true);
        Some(key.clone())
    }

    pub(crate) fn devices(&self) -> Vec<DeviceSnapshot> {
        lock(&self.inner)
            .devices
            .iter()
            .map(|(key, record)| DeviceSnapshot {
                device_id: record.id.clone(),
                key: key.clone(),
                label: record.label.clone(),
                revoked: record.revoked,
                paired_at_ms: record.paired_at_ms,
            })
            .collect()
    }

    pub(crate) fn authenticate(
        &self,
        hello: &ClientHello,
    ) -> Result<ConnectionIdentity, HandshakeRejectReason> {
        let mut inner = lock(&self.inner);
        let (key, device_id, scope, revoked) = match &hello.credential {
            ClientCredential::LocalOsUser { user } => {
                if user != &inner.os_user {
                    return Err(HandshakeRejectReason::CredentialRejected {
                        detail: "本机 IPC 只接受与 daemon 同名的 OS 用户".to_string(),
                    });
                }
                let key = format!("os:{user}");
                if !inner.devices.contains_key(&key) {
                    let (revoker, _) = watch::channel(false);
                    let id = inner.next_device_id;
                    inner.next_device_id += 1;
                    inner.devices.insert(
                        key.clone(),
                        DeviceRecord {
                            id: format!("dev-{id:04}"),
                            scope: Scope::Owner,
                            label: "local-os-user".to_string(),
                            paired_at_ms: now_ms(),
                            revoker,
                            revoked: false,
                        },
                    );
                }
                let record = inner.devices.get(&key).expect("刚插入的记录必须存在");
                (
                    key,
                    record.id.clone(),
                    record.scope,
                    record.revoker.subscribe(),
                )
            }
            ClientCredential::PairedDevice { token } => {
                let digest = crate::ringing_state::device_registry::token_digest(token);
                let key = format!("device-digest:{digest}");
                let Some(record) = inner.devices.get(&key) else {

                    return Err(HandshakeRejectReason::CredentialRejected {
                        detail: "设备凭据不被接受".to_string(),
                    });
                };
                if record.revoked {
                    return Err(HandshakeRejectReason::CredentialRejected {
                        detail: "设备凭据不被接受".to_string(),
                    });
                }
                (
                    key,
                    record.id.clone(),
                    record.scope,
                    record.revoker.subscribe(),
                )
            }
            ClientCredential::IrohEndpoint { .. } => {
                return Err(HandshakeRejectReason::CredentialRejected {
                    detail: "远端 iroh 传输在 v4.8 接线，本切片只开本地 IPC/内存闭环".to_string(),
                });
            }
        };
        Ok(ConnectionIdentity {
            device: key,
            device_id,
            scope,
            client_instance_id: hello.client_instance_id.clone(),
            revoked,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use qaqh_protocol::ClientKind;

    fn hello(credential: ClientCredential) -> ClientHello {
        ClientHello::new("instance-1", ClientKind::Desktop, credential)
    }

    fn register_device(table: &IdentityTable, token: &str, label: &str, scope: Scope) -> String {
        let digest = crate::ringing_state::device_registry::token_digest(token);
        table.register_device_digest(&digest, &format!("test-{digest}"), label, scope, 0)
    }

    #[test]
    fn same_os_user_is_owner_and_others_are_rejected() {
        let table = IdentityTable::new("qaqh");
        let owner = table
            .authenticate(&hello(ClientCredential::LocalOsUser {
                user: "qaqh".into(),
            }))
            .expect("本机同名用户必须通过");
        assert_eq!(owner.scope, Scope::Owner);
        assert!(
            table
                .authenticate(&hello(ClientCredential::LocalOsUser {
                    user: "intruder".into()
                }))
                .is_err(),
            "不同名 OS 用户必须被拒"
        );
    }

    #[test]
    fn unknown_and_revoked_tokens_are_rejected_without_enumeration_detail() {
        let table = IdentityTable::new("qaqh");
        let unknown = table
            .authenticate(&hello(ClientCredential::PairedDevice {
                token: "nope".into(),
            }))
            .expect_err("未知令牌必须被拒");
        let key = register_device(&table, "phone", "手机", Scope::Device);
        assert!(key.starts_with("device-digest:"));
        let identity = table
            .authenticate(&hello(ClientCredential::PairedDevice {
                token: "phone".into(),
            }))
            .expect("认证");
        assert!(table
            .revoke_device_with_key(&identity.device_id)
            .is_some());
        let revoked = table
            .authenticate(&hello(ClientCredential::PairedDevice {
                token: "phone".into(),
            }))
            .expect_err("已吊销令牌必须被拒");
        let detail = |reason: HandshakeRejectReason| match reason {
            HandshakeRejectReason::CredentialRejected { detail } => detail,
            other => panic!("必须是凭据拒绝，实际 {other:?}"),
        };

        assert_eq!(detail(unknown), detail(revoked));
    }

    #[test]
    fn revocation_wakes_every_live_connection_of_that_device() {
        let table = IdentityTable::new("qaqh");
        register_device(&table, "phone", "手机", Scope::Device);
        let first = table
            .authenticate(&hello(ClientCredential::PairedDevice {
                token: "phone".into(),
            }))
            .expect("认证");
        let second = table
            .authenticate(&hello(ClientCredential::PairedDevice {
                token: "phone".into(),
            }))
            .expect("认证");
        assert!(!*first.revoked.borrow());
        assert!(table
            .revoke_device_with_key(&first.device_id)
            .is_some());
        assert!(*first.revoked.borrow(), "第一连接必须被通知");
        assert!(*second.revoked.borrow(), "第二连接也必须被通知");
    }

    #[test]
    fn device_list_never_leaks_tokens() {
        let table = IdentityTable::new("qaqh");
        register_device(&table, "super-secret-token", "手机", Scope::Device);
        let devices = table.devices();
        assert_eq!(devices.len(), 1);
        for device in &devices {
            assert!(!device.device_id.contains("super-secret-token"));
            assert!(!device.label.contains("super-secret-token"));
            assert!(
                !device.key.contains("super-secret-token")
                    && device.key.starts_with("device-digest:")
            );
        }
    }

    #[test]
    fn device_scope_cannot_touch_admin_surface() {
        let table = IdentityTable::new("qaqh");
        register_device(&table, "phone", "手机", Scope::Device);
        let device = table
            .authenticate(&hello(ClientCredential::PairedDevice {
                token: "phone".into(),
            }))
            .expect("认证");
        assert_eq!(device.scope, Scope::Device);
        let error = device.require_owner("System::Stop").expect_err("必须拒绝");
        assert_eq!(error.code, qaqh_protocol::ErrorCode::PermissionDenied);
    }
}
