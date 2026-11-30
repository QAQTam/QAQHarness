
use crate::registry::spawn::session_cwd;

impl qaqh_gitx::GitxHost for crate::service::QaqhService {
    fn source_workspace(&self, session_id: &str) -> Option<std::path::PathBuf> {
        session_cwd(&self.owners, session_id)
            .filter(|cwd| !cwd.is_empty() && std::path::Path::new(cwd).is_dir())
            .map(std::path::PathBuf::from)
    }
}
