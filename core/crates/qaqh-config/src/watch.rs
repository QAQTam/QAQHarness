
use std::sync::{Arc, OnceLock};

use tokio::sync::watch;

use crate::config::Config;

static CHANNEL: OnceLock<watch::Sender<Option<Arc<Config>>>> = OnceLock::new();

static LATEST: OnceLock<std::sync::Mutex<Option<Arc<Config>>>> = OnceLock::new();

fn channel() -> &'static watch::Sender<Option<Arc<Config>>> {
    CHANNEL.get_or_init(|| watch::channel(None).0)
}

fn latest_slot() -> &'static std::sync::Mutex<Option<Arc<Config>>> {
    LATEST.get_or_init(|| std::sync::Mutex::new(None))
}

pub fn subscribe() -> watch::Receiver<Option<Arc<Config>>> {
    channel().subscribe()
}

pub fn latest() -> Option<Arc<Config>> {
    latest_slot()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

pub(crate) fn publish(cfg: Arc<Config>) {
    *latest_slot().lock().unwrap_or_else(|e| e.into_inner()) = Some(cfg.clone());

    let _ = channel().send(Some(cfg));
}

pub fn authoritative() -> Option<Config> {
    match crate::Config::load() {
        Ok(cfg) => Some(cfg),
        Err(_) => latest().map(|arc| (*arc).clone()),
    }
}

pub fn reload_from_disk() -> bool {
    match crate::Config::load() {
        Ok(cfg) => {
            publish(Arc::new(cfg));
            true
        }
        Err(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn push_path_receiver_sees_update() {
        let rx = subscribe();
        publish(Arc::new(Config {
            context_length: 123_456,
            ..Default::default()
        }));
        assert_eq!(
            rx.borrow().clone().expect("pushed snapshot").context_length,
            123_456
        );
    }

    #[test]
    fn mirror_survives_zero_receiver_publish() {

        publish(Arc::new(Config {
            context_length: 654_321,
            ..Default::default()
        }));
        assert_eq!(latest().expect("mirror snapshot").context_length, 654_321);
    }

    #[test]
    fn reload_from_disk_publishes_or_skips() {

        let before = latest();
        let _ = reload_from_disk();
        let after = latest();

        match (before, after) {
            (Some(_), Some(_)) => {}
            (None, None) => {}
            (None, Some(_)) => {}
            (Some(_), None) => panic!("reload_from_disk 不得清空 latest 镜像"),
        }
    }
}
