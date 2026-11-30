
#[tokio::main]
async fn main() -> agent_client_protocol::Result<()> {
    qaqh_acp::run_stdio().await
}
