
use qaqh_engine::QaqhService;
use qaqh_engine::service::providers::types::{ProviderUpsertDto, SecretWrite};

static SERVICE: std::sync::OnceLock<QaqhService> = std::sync::OnceLock::new();

static CATALOG_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn catalog_guard() -> std::sync::MutexGuard<'static, ()> {
    CATALOG_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn service() -> &'static QaqhService {
    SERVICE.get_or_init(|| {
        static TMP: std::sync::OnceLock<tempfile::TempDir> = std::sync::OnceLock::new();
        let tmp = TMP.get_or_init(|| {
            let tmp = tempfile::tempdir().expect("isolated data root tempdir");

            unsafe {
                std::env::set_var("QAQH_DATA_DIR", tmp.path().join(".qaqh"));
                std::env::set_var("HOME", tmp.path());
                std::env::set_var("USERPROFILE", tmp.path());
            }
            tmp
        });
        let _ = tmp;
        QaqhService::init(qaqh_config_schema::platform::data_dir())
    })
}

fn provider_dto(name: &str) -> ProviderUpsertDto {
    ProviderUpsertDto {
        name: name.to_string(),
        base_url: "https://provider.invalid/v1".to_string(),
        wire: qaqh_config_schema::provider::Wire::Chat,
        credential: qaqh_config_schema::provider::CredentialSource::ApiKey,
        headers: Default::default(),
        compat: None,
        api_key: SecretWrite::Keep,
    }
}

fn model() -> qaqh_config_schema::profile::ModelDef {
    qaqh_config_schema::profile::ModelDef::default()
}

fn catalog_revision() -> u64 {
    service().provider_catalog().expect("catalog")["revision"]
        .as_u64()
        .expect("revision")
}

#[tokio::test]
async fn revision_zero_is_a_valid_first_write_not_a_skip() {
    let _guard = catalog_guard();
    let service = service();

    let current = catalog_revision();
    let upserted = service
        .provider_upsert("acme-zero", &provider_dto("Acme Zero"), Some(current))
        .await
        .expect("CAS hit write");
    assert_eq!(
        upserted["revision"].as_u64(),
        Some(current + 1),
        "首次写推进 revision"
    );

    let conflict = service
        .provider_upsert("acme-zero", &provider_dto("Acme"), Some(current))
        .await;
    assert!(
        matches!(conflict, Err(qaqh_engine::QaqhError::Conflict { .. })),
        "stale revision must conflict, got {conflict:?}"
    );
}

#[tokio::test]
async fn stale_revision_is_rejected_and_catalog_stays_consistent() {
    let _guard = catalog_guard();
    let service = service();
    let current = catalog_revision();
    let stale = service
        .provider_model_upsert(
            "acme-zero",
            "m-conflict",
            Some(current.wrapping_sub(1)),
            model(),
        )
        .await;
    assert!(matches!(
        stale,
        Err(qaqh_engine::QaqhError::Conflict { .. })
    ));
    assert_eq!(catalog_revision(), current, "冲突后目录 revision 不变");
}

#[tokio::test]
async fn referenced_provider_and_model_cannot_be_deleted() {
    let _guard = catalog_guard();
    let service = service();
    let current = catalog_revision();
    service
        .provider_upsert("acme-guard", &provider_dto("Acme Guard"), Some(current))
        .await
        .expect("provider");
    let revision = catalog_revision();
    service
        .provider_model_upsert("acme-guard", "m-guard", Some(revision), model())
        .await
        .expect("model");
    let revision = catalog_revision();
    service
        .set_default_model_selection(
            Some(revision),
            qaqh_config_schema::profile::ModelSelection {
                provider_id: "acme-guard".into(),
                model_id: "m-guard".into(),
                options: Default::default(),
            },
        )
        .await
        .expect("default selection");

    let model_conflict = service
        .provider_model_delete("acme-guard", "m-guard", None)
        .await;
    assert!(
        model_conflict.is_err(),
        "referenced model must not be deletable"
    );

    let provider_conflict = service.provider_delete("acme-guard", None).await;
    assert!(
        provider_conflict.is_err(),
        "referenced provider must not be deletable"
    );

    service
        .provider_upsert(
            "acme-repoint",
            &provider_dto("Acme Repoint"),
            Some(catalog_revision()),
        )
        .await
        .expect("repoint provider");
    service
        .provider_model_upsert(
            "acme-repoint",
            "m-repoint",
            Some(catalog_revision()),
            model(),
        )
        .await
        .expect("repoint model");
    let latest = catalog_revision();
    service
        .set_default_model_selection(
            Some(latest),
            qaqh_config_schema::profile::ModelSelection {
                provider_id: "acme-repoint".into(),
                model_id: "m-repoint".into(),
                options: Default::default(),
            },
        )
        .await
        .expect("repoint default");
    service
        .provider_delete("acme-guard", None)
        .await
        .expect("delete after unreference");
}

#[tokio::test]
async fn deepseek_account_provider_upsert_enforces_responses_wire_and_official_origin() {
    let _guard = catalog_guard();
    let service = service();
    let mut bad_wire = provider_dto("DeepSeek OAuth Bad Wire");
    bad_wire.base_url = "https://api.deepseek.com".into();
    bad_wire.wire = qaqh_config_schema::provider::Wire::Chat;
    bad_wire.credential = qaqh_config_schema::provider::CredentialSource::DeepseekAccount;
    assert!(
        service
            .provider_upsert("ds-bad-wire", &bad_wire, None)
            .await
            .is_err(),
        "DeepseekAccount 走 Chat wire 必须在提交侧被拒绝"
    );

    let mut bad_origin = provider_dto("DeepSeek OAuth Bad Origin");
    bad_origin.base_url = "https://proxy.example.com".into();
    bad_origin.wire = qaqh_config_schema::provider::Wire::Responses;
    bad_origin.credential = qaqh_config_schema::provider::CredentialSource::DeepseekAccount;
    assert!(
        service
            .provider_upsert("ds-bad-origin", &bad_origin, None)
            .await
            .is_err(),
        "DeepseekAccount 指向非官方推理 origin 必须在提交侧被拒绝"
    );

    let mut valid = provider_dto("DeepSeek OAuth");
    valid.base_url = "https://api.deepseek.com/".into();
    valid.wire = qaqh_config_schema::provider::Wire::Responses;
    valid.credential = qaqh_config_schema::provider::CredentialSource::DeepseekAccount;
    service
        .provider_upsert("ds-valid-test", &valid, None)
        .await
        .expect("合法 DeepseekAccount 配置必须放行");
    service
        .provider_delete("ds-valid-test", None)
        .await
        .expect("cleanup");
}
