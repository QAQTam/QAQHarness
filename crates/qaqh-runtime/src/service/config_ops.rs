
use serde_json::Value;

use crate::error::{QaqhError, QaqhResult};

use super::QaqhService;

pub(crate) fn load_config() -> Result<qaqh_profile::ConfigDto, String> {
    let cfg = qaqh_config::Config::load().map_err(|error| error.to_string())?;

    Ok(qaqh_config::dto::to_dto(&cfg))
}

impl QaqhService {

    pub fn load_config_json(&self) -> QaqhResult<Value> {
        let dto = load_config().map_err(QaqhError::message)?;
        serde_json::to_value(dto).map_err(|error| QaqhError::message(error))
    }

    pub async fn save_config_patch(&self, patch: qaqh_profile::ConfigPatch) -> QaqhResult<()> {
        log::info!("[config.save] saving configuration");
        self.update_config_and_reload(|cfg| qaqh_config::dto::apply_patch(cfg, &patch))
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
        self.update_config_and_reload(|cfg| {
            cfg.permission_level = level;
            Ok(())
        })
        .await?;
        log::info!("[config] permission level set to {level}");
        Ok(())
    }
}
