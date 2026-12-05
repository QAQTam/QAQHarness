fn main() {
    println!("cargo:rerun-if-env-changed=QAQH_BUILD_ID");
    println!("cargo:rerun-if-env-changed=QAQH_BUILD_VERSION");
    println!("cargo:rerun-if-env-changed=QAQH_CHANNEL");

    embed_windows_icon();

    let build_id = std::env::var("QAQH_BUILD_ID")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string());
    println!("cargo:rustc-env=QAQH_BUILD_ID={build_id}");

    let build_version = std::env::var("QAQH_BUILD_VERSION")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string());
    println!("cargo:rustc-env=QAQH_BUILD_VERSION={build_version}");
}

#[cfg(target_os = "windows")]
fn embed_windows_icon() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    const ICON_PATH: &str = "../../assets/qaqh-harness.ico";
    println!("cargo:rerun-if-changed={ICON_PATH}");
    let mut res = winresource::WindowsResource::new();
    res.set_icon(ICON_PATH);
    res.set("FileDescription", "QAQ-Harness Core");
    res.set("ProductName", "QAQ-Harness");
    res.compile()
        .expect("failed to compile Windows resources (icon)");
}

#[cfg(not(target_os = "windows"))]
fn embed_windows_icon() {}
