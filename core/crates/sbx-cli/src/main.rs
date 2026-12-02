
#[cfg(windows)]
mod win;

#[cfg(windows)]
fn main() {
    win::main();
}

#[cfg(not(windows))]
fn main() {
    eprintln!("sbx is a Windows-only tool (TokenPlane + ProjFS); not available on this platform");
    std::process::exit(2);
}
