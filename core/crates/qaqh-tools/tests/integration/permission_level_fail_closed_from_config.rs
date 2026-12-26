
use std::io::Write;

use qaqh_tools::workspace::PermissionLevel;
use qaqh_tools::workspace::permission::{ToolCategory, needs_permission};

#[test]
fn config_patch_rejects_invalid_permission_level_without_mutating() {
    let mut cfg = qaqh_config::Config {
        permission_level: 2,
        ..Default::default()
    };

    for invalid in [0u64, 4, 5, 255] {
        let patch: qaqh_config_schema::profile::ConfigPatch =
            serde_json::from_value(serde_json::json!({ "permissionLevel": invalid }))
                .expect("deserialize patch");
        let result = qaqh_config::dto::apply_patch(&mut cfg, &patch);
        assert!(
            result.is_err(),
            "permissionLevel={invalid} must be rejected by the config write port"
        );
        assert_eq!(
            cfg.permission_level, 2,
            "rejected patch must not leave a poisoned permission_level behind"
        );
    }

    for valid in [1u64, 2, 3] {
        let patch_ok: qaqh_config_schema::profile::ConfigPatch =
            serde_json::from_value(serde_json::json!({ "permissionLevel": valid }))
                .expect("deserialize patch");
        qaqh_config::dto::apply_patch(&mut cfg, &patch_ok).expect("valid level applies");
        assert_eq!(cfg.permission_level, valid as u8);
    }
}

#[test]
fn config_load_migrates_legacy_four_tier_values() {
    for (legacy, expect_tier) in [
        (1u8, PermissionLevel::ReadOnly),
        (2, PermissionLevel::ReadOnly),
        (3, PermissionLevel::WorkspaceWrite),
        (4, PermissionLevel::SkipPermissions),
    ] {
        let temp_home = std::env::temp_dir().join(format!(
            "qaqh-permission-mig-{}-{}-{}",
            std::process::id(),
            legacy,
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        let config_dir = temp_home.join("qaqh");
        std::fs::create_dir_all(&config_dir).expect("create config dir");
        let config_path = config_dir.join("config.toml");
        let mut file = std::fs::File::create(&config_path).expect("create config.toml");
        writeln!(file, "permission_level = {legacy}").expect("write config.toml");
        drop(file);

        let store = qaqh_config_schema::persistent::ConfigStore::new(config_path);
        let cfg = qaqh_config::Config::load_from_paths_with(
            store,
            qaqh_config::secrets::SecretStore::new(temp_home.join("secrets.toml")),
        )
        .expect("load config");

        assert_eq!(
            cfg.permission_level,
            expect_tier.to_u8(),
            "legacy permission_level={legacy} must migrate to {}",
            expect_tier.as_str()
        );

        let _ = std::fs::remove_dir_all(&temp_home);
    }
}

#[test]
fn config_load_prefers_tier_key_and_validates_range() {
    for (tier, level, expect) in [
        (1u8, Some(4u8), PermissionLevel::ReadOnly),
        (3, Some(1), PermissionLevel::SkipPermissions),
        (4, None, PermissionLevel::ReadOnly),
        (5, None, PermissionLevel::ReadOnly),
        (0, Some(3), PermissionLevel::ReadOnly),
    ] {
        let temp_home = std::env::temp_dir().join(format!(
            "qaqh-permission-tier-{}-{}-{}",
            std::process::id(),
            tier,
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        let config_dir = temp_home.join("qaqh");
        std::fs::create_dir_all(&config_dir).expect("create config dir");
        let config_path = config_dir.join("config.toml");
        let mut file = std::fs::File::create(&config_path).expect("create config.toml");
        if let Some(pl) = level {
            writeln!(file, "permission_tier = {tier}").unwrap();
            writeln!(file, "permission_level = {pl}").unwrap();
        } else {
            writeln!(file, "permission_tier = {tier}").unwrap();
        }
        drop(file);

        let store = qaqh_config_schema::persistent::ConfigStore::new(config_path);
        let cfg = qaqh_config::Config::load_from_paths_with(
            store,
            qaqh_config::secrets::SecretStore::new(temp_home.join("secrets.toml")),
        )
        .expect("load config");
        assert_eq!(
            cfg.permission_level,
            expect.to_u8(),
            "tier={tier} level={level:?} must resolve to {}",
            expect.as_str()
        );
        let _ = std::fs::remove_dir_all(&temp_home);
    }
}

#[test]
fn config_load_clamps_invalid_persisted_permission_level() {
    for raw in [0u8, 5, 255] {
        let temp_home = std::env::temp_dir().join(format!(
            "qaqh-permission-load-{}-{}-{}",
            std::process::id(),
            raw,
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        let config_dir = temp_home.join("qaqh");
        std::fs::create_dir_all(&config_dir).expect("create config dir");
        let config_path = config_dir.join("config.toml");
        let mut file = std::fs::File::create(&config_path).expect("create config.toml");
        writeln!(file, "permission_level = {raw}").expect("write config.toml");
        drop(file);

        let store = qaqh_config_schema::persistent::ConfigStore::new(config_path);
        let cfg = qaqh_config::Config::load_from_paths_with(
            store,
            qaqh_config::secrets::SecretStore::new(temp_home.join("secrets.toml")),
        )
        .expect("load config");

        let resolved = PermissionLevel::from_u8(cfg.permission_level);
        assert_ne!(
            resolved,
            PermissionLevel::SkipPermissions,
            "persisted permission_level={raw} must not load as skip-permissions"
        );
        assert_eq!(
            resolved,
            PermissionLevel::ReadOnly,
            "persisted permission_level={raw} must conservatively resolve to read-only"
        );

        let workspace = temp_home.join("ws");
        std::fs::create_dir_all(&workspace).expect("create workspace");
        let decision = needs_permission(
            resolved,
            "write",
            &serde_json::json!({ "path": workspace.join("a.txt") }),
            &workspace,
            &std::collections::HashSet::new(),
            ToolCategory::Write,
        );
        assert!(
            matches!(decision, qaqh_tools::workspace::PermissionDecision::AskUser { .. }),
            "loaded level for permission_level={raw} must still ask for approval"
        );

        let _ = std::fs::remove_dir_all(&temp_home);
    }
}
