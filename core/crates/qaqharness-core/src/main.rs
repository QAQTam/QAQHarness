#![deny(unsafe_code)]

#[cfg(not(test))]
#[global_allocator]
static GLOBAL_ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn main() {
    qaqharness_core::cli::run()
}
