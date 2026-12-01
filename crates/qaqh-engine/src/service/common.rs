
pub(crate) fn release_freed_heap_memory() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {

        #[allow(unsafe_code)]
        let returned = unsafe { libc::malloc_trim(0) };
        if returned == 1 {
            log::debug!("[memory] malloc_trim(0): freed heap pages returned to OS");
        }
    }
}
