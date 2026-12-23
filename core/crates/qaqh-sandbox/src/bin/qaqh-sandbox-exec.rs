fn main() {
    if std::env::args().nth(1).as_deref() == Some("--probe-network") {
        std::process::exit(qaqh_sandbox::probe_network_main(
            std::env::args().nth(2).as_deref(),
        ));
    }
    std::process::exit(qaqh_sandbox::helper_main());
}
