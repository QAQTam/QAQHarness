pub(crate) fn secure_http_client() -> reqwest::Client {
    let builder = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none());
    #[cfg(target_os = "android")]
    let builder = builder.tls_certs_only(load_android_system_certs());
    builder
        .build()
        .expect("static SDK HTTP client configuration must be valid")
}

#[cfg(target_os = "android")]
fn load_android_system_certs() -> Vec<reqwest::Certificate> {
    let mut certs = Vec::new();
    let dirs = [
        "/apex/com.android.conscrypt/cacerts",
        "/system/etc/security/cacerts",
        "/data/misc/user/0/cacerts-added",
    ];
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            if let Ok(bytes) = std::fs::read(entry.path()) {
                if let Ok(parsed) = reqwest::Certificate::from_pem_bundle(&bytes) {
                    certs.extend(parsed);
                }
            }
        }
        if !certs.is_empty() && dir != "/data/misc/user/0/cacerts-added" {
            continue;
        }
    }
    certs
}
