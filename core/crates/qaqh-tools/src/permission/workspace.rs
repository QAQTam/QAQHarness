
use std::path::{Path, PathBuf};

pub fn qaqh_dir_in(workspace: &str) -> PathBuf {
    if !workspace.is_empty() && workspace != "." {
        Path::new(workspace).join(".qaqh")
    } else {
        qaqh_config_schema::platform::data_dir().join("workspace")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qaqh_dir_returns_workspace_subdir_when_set() {
        let dir = qaqh_dir_in("/home/user/project");
        assert_eq!(dir, Path::new("/home/user/project/.qaqh"));
    }

    #[test]
    fn qaqh_dir_falls_back_when_empty() {
        let dir = qaqh_dir_in("");
        let expected = qaqh_config_schema::platform::data_dir().join("workspace");
        assert_eq!(dir, expected);
    }

    #[test]
    fn qaqh_dir_falls_back_when_dot() {
        let dir = qaqh_dir_in(".");
        let expected = qaqh_config_schema::platform::data_dir().join("workspace");
        assert_eq!(dir, expected);
    }
}
