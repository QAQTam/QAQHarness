
pub mod direct;
pub mod env_overlay;
pub mod handler;
pub mod head_tail;
pub mod pipe;
pub mod pty_exec;
pub mod shell;
pub mod truncate;
pub mod uutils;

#[cfg(windows)]
pub(crate) mod mxc_exec;
#[cfg(windows)]
pub(crate) mod mxc_output;
#[cfg(windows)]
pub(crate) mod mxc_support;
#[cfg(windows)]
pub(crate) mod mxc_toolchain;

pub use shell::{
    apply_default_shell, apply_shell_paths, bootstrap, configured_default_shell,
    configured_shell_paths, shell_path_override, user_shell_argv,
};

#[cfg(test)]
pub(crate) use direct::{direct_exec, reader_eof_warning};
#[cfg(test)]
pub(crate) use handler::{
    detect_background_derivation, normalize_command_rg, run_exec, run_exec_for_test,
    shell_available,
};
#[cfg(test)]
pub(crate) use pipe::{PipePumpCtx, Readiness, drain_pipe_to_registry};

#[cfg(all(test, windows))]
pub(crate) use pipe::decode_windows_oem;
#[cfg(test)]
pub(crate) use shell::{
    PS_EXIT_CODE_TAIL, PS_UTF8_PREAMBLE, Shell, base64_decode, executable_in_dirs,
    executable_on_path, ps_encode,
};
#[cfg(test)]
pub(crate) use truncate::char_truncate;

#[cfg(test)]
mod tests;

#[cfg(all(test, windows))]
mod mxc_tests;
