//! Ringing daemon runtime state that sits beside the session owner:
//! command receipts, large content, leases, and device records.

#![cfg_attr(not(test), forbid(unsafe_code))]

pub mod device_registry;
pub mod hub;
pub mod pairing;
pub mod pending_store;
pub mod receipt;

pub use device_registry::{DeviceRecord, DeviceRegistry, Scope};
pub use hub::RingingHub;
pub use pairing::{DEFAULT_PAIRING_TOKEN_TTL_MS, PairingGrant, PairingTable};
pub use pending_store::{ExistingCommandReceipt, PendingCommandStore};
pub use receipt::{
    AskOutcome, CommandReceiptDetail, CommandReceiptResult, CommandReceiptState,
    CommandReceiptStatus, SyncCommandResult,
};
