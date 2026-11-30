
use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex};

use qaqh_ringing_v3::ControlReply;
use tokio::sync::watch;

use super::identity::DeviceKey;
use super::lock;

pub(crate) const MAX_COMPLETED_RECEIPTS: usize = 4096;

type ReceiptKey = (DeviceKey, String);

enum ReceiptSlot {
    InFlight(watch::Receiver<Option<Arc<ControlReply>>>),
    Done(Arc<ControlReply>),
}

pub(crate) enum ReceiptStart {

    Fresh {

        publish: watch::Sender<Option<Arc<ControlReply>>>,
    },

    Duplicate(Arc<ControlReply>),

    Wait(watch::Receiver<Option<Arc<ControlReply>>>),
}

struct TableInner {
    slots: BTreeMap<ReceiptKey, ReceiptSlot>,
    completed_order: VecDeque<ReceiptKey>,
}

pub(crate) struct ReceiptTable {
    inner: Mutex<TableInner>,
}

impl ReceiptTable {

    pub(crate) fn new() -> Self {
        Self {
            inner: Mutex::new(TableInner {
                slots: BTreeMap::new(),
                completed_order: VecDeque::new(),
            }),
        }
    }

    pub(crate) fn begin(&self, device: &DeviceKey, command_id: &str) -> ReceiptStart {
        let key = (device.clone(), command_id.to_string());
        let mut inner = lock(&self.inner);
        match inner.slots.get(&key) {
            Some(ReceiptSlot::Done(reply)) => ReceiptStart::Duplicate(Arc::clone(reply)),
            Some(ReceiptSlot::InFlight(receiver)) => ReceiptStart::Wait(receiver.clone()),
            None => {
                let (publish, receiver) = watch::channel(None);
                inner.slots.insert(key, ReceiptSlot::InFlight(receiver));
                ReceiptStart::Fresh { publish }
            }
        }
    }

    pub(crate) fn finish(
        &self,
        device: &DeviceKey,
        command_id: &str,
        reply: ControlReply,
        publish: &watch::Sender<Option<Arc<ControlReply>>>,
    ) -> Arc<ControlReply> {
        let key = (device.clone(), command_id.to_string());
        let reply = Arc::new(reply);
        {
            let mut inner = lock(&self.inner);
            inner
                .slots
                .insert(key.clone(), ReceiptSlot::Done(Arc::clone(&reply)));
            inner.completed_order.push_back(key);
            while inner.completed_order.len() > MAX_COMPLETED_RECEIPTS {
                if let Some(evict) = inner.completed_order.pop_front()
                    && matches!(inner.slots.get(&evict), Some(ReceiptSlot::Done(_)))
                {
                    inner.slots.remove(&evict);
                }
            }
        }
        publish.send_replace(Some(Arc::clone(&reply)));
        reply
    }

    pub(crate) fn abandon(&self, device: &DeviceKey, command_id: &str) {
        let key = (device.clone(), command_id.to_string());
        let mut inner = lock(&self.inner);
        if matches!(inner.slots.get(&key), Some(ReceiptSlot::InFlight(_))) {
            inner.slots.remove(&key);
        }
    }
}
