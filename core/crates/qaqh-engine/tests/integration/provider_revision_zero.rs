
use qaqh_engine::service::providers::types::{ProviderUpsertDto, SecretWrite};
use qaqh_engine::QaqhService;

static SERVICE: std::sync::OnceLock<QaqhService> = std::sync::OnceLock::new();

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

#[tokio::test]
async fn fresh_catalog_writes_at_revision_zero_and_conflicts_after() {
    let service = service();

    let catalog = service.provider_catalog().expect("catalog");
    assert_eq!(catalog["revision"].as_u64(), Some(0), "新目录 revision = 0");
    let dto = ProviderUpsertDto {
        name: "Fresh".into(),
        base_url: "https://provider.invalid/v1".into(),
        wire: qaqh_config_schema::provider::Wire::Chat,
        credential: qaqh_config_schema::provider::CredentialSource::ApiKey,
        headers: Default::default(),
        compat: None,
        api_key: SecretWrite::Keep,
    };
    let upserted = service
        .provider_upsert("fresh-provider", &dto, Some(0))
        .await
        .expect("revision 0 first write must succeed");
    assert_eq!(upserted["revision"].as_u64(), Some(1));

    let conflict = service
        .provider_upsert("fresh-provider", &dto, Some(0))
        .await;
    assert!(
        matches!(conflict, Err(qaqh_engine::QaqhError::Conflict { .. })),
        "stale revision 0 must conflict"
    );

    service
        .provider_model_upsert(
            "fresh-provider",
            "m1",
            Some(1),
            qaqh_config_schema::profile::ModelDef::default(),
        )
        .await
        .expect("revision 1 write");
}
