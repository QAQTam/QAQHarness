
pub async fn shutdown_global() {
    crate::manager_slot().shutdown_all().await;
}
