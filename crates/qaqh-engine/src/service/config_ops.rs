use serde_json::Value;

use crate::error::{QaqhError, QaqhResult};

use super::QaqhService;

pub(crate) fn load_config() -> Result<qaqh_config::profile::ConfigDto, String> {
    let cfg = qaqh_config::Config::load().map_err(|error| error.to_string())?;

    Ok(qaqh_config::dto::to_dto(&cfg))
}

impl QaqhService {

    pub fn load_config_json(&self) -> QaqhResult<Value> {
        let dto = load_config().map_err(QaqhError::message)?;
        serde_json::to_value(dto).map_err(|error| QaqhError::message(error))
    }

    pub async fn save_config_patch(&self, patch: qaqh_config::profile::ConfigPatch) -> QaqhResult<()> {
        log::info!("[config.save] saving configuration");
        self.update_config_and_reload(move |cfg| qaqh_config::dto::apply_patch(cfg, &patch))
            .await
            .map(|_| ())
            .map_err(QaqhError::message)
    }

    pub async fn set_permission_level(&self, level: u8) -> QaqhResult<()> {
        if !(1..=4).contains(&level) {
            return Err(QaqhError::invalid(format!(
                "invalid permission level {level} (must be 1-4: 1=read-only, 2=workspace-write, 3=skip-permissions, 4=os-sandbox)"
            )));
        }
        self.update_config_and_reload(move |cfg| {
            cfg.permission_level = level;
            Ok(())
        })
        .await?;
        log::info!("[config] permission level set to {level}");
        Ok(())
    }

    async fn notify_config_changed(&self) {
        let failed = self.broadcast_reload_config().await;
        if !failed.is_empty() {
            log::warn!(
                "[config] reload broadcast failed for: {}",
                failed.join("; ")
            );
        }
    }

    pub(crate) async fn update_config_and_reload<F>(
        &self,
        mutate: F,
    ) -> QaqhResult<qaqh_config::Config>
    where
        F: FnOnce(&mut qaqh_config::Config) -> Result<(), String> + Send + 'static,
    {
        let config = tokio::task::spawn_blocking(move || qaqh_config::Config::update(mutate))
            .await
            .map_err(|error| QaqhError::message(format!("config update task: {error}")))?
            .map_err(QaqhError::message)?;
        self.notify_config_changed().await;
        Ok(config)
    }
}
