use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};

pub fn exec_output_log_dir(data_dir: &Path, session_id: &str) -> PathBuf {
    qaqh_config_schema::exec_log_path::exec_output_log_dir(data_dir, session_id)
}

pub fn exec_output_log_path_in(
    data_dir: &Path,
    session_id: &str,
    exec_session_id: &str,
) -> PathBuf {
    qaqh_config_schema::exec_log_path::exec_output_log_path(data_dir, session_id, exec_session_id)
}

pub(crate) fn append_exec_log(path: &Path, text: &str) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut file = OpenOptions::new().create(true).append(true).open(path)?;
    file.write_all(text.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_path_is_derived_from_one_rule() {
        let data_dir = Path::new("/data");
        assert_eq!(
            exec_output_log_path_in(data_dir, "SES-1", "execs_01A"),
            PathBuf::from("/data/sessions/SES-1/exec/execs_01A.log")
        );
        assert_eq!(
            exec_output_log_dir(data_dir, "SES-1"),
            PathBuf::from("/data/sessions/SES-1/exec")
        );
    }
}
