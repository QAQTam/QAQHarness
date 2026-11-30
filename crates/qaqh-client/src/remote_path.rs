
pub fn display_path(host: &str, remote_path: &str) -> String {
    let host = host
        .trim()
        .trim_start_matches("http://")
        .trim_start_matches("https://")
        .trim_end_matches('/');
    if host.is_empty() {
        return remote_path.to_string();
    }
    let path = remote_path.trim_start_matches('/');
    format!("//{host}/{path}")
}

pub fn remote_path_from_display(input: &str) -> Option<String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(rest) = trimmed.strip_prefix("//") {

        let body = rest
            .split_once('/')
            .map(|(_, body)| body)
            .unwrap_or_default();
        if body.is_empty() {
            return Some("/".to_string());
        }

        let bytes = body.as_bytes();
        if bytes.len() >= 2 && bytes[1] == b':' && bytes[0].is_ascii_alphabetic() {
            return Some(body.replace('\\', "/"));
        }
        let path = format!("/{body}");
        return Some(path);
    }
    if trimmed.starts_with('/') {
        return Some(trimmed.to_string());
    }

    let bytes = trimmed.as_bytes();
    if bytes.len() >= 2 && bytes[1] == b':' && (bytes[0].is_ascii_alphabetic()) {
        return Some(trimmed.replace('\\', "/"));
    }
    None
}

pub fn display_host(base_url: &str) -> &str {
    base_url
        .trim()
        .trim_start_matches("http://")
        .trim_start_matches("https://")
        .trim_end_matches('/')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_path_uses_double_slash_ip_form() {
        assert_eq!(
            display_path("192.168.1.10", "/home/alice/proj"),
            "//192.168.1.10/home/alice/proj"
        );
        assert_eq!(
            display_path("http://192.168.1.10:64413", "/home/alice"),
            "//192.168.1.10:64413/home/alice"
        );
    }

    #[test]
    fn display_path_handles_root_and_empty_host() {
        assert_eq!(display_path("10.0.0.2", "/"), "//10.0.0.2/");
        assert_eq!(display_path("", "/home/a"), "/home/a");
    }

    #[test]
    fn from_display_strips_authority() {
        assert_eq!(
            remote_path_from_display("//192.168.1.10/home/alice/proj"),
            Some("/home/alice/proj".into())
        );
        assert_eq!(
            remote_path_from_display("//192.168.1.10/"),
            Some("/".into())
        );
    }

    #[test]
    fn from_display_passes_through_daemon_paths() {
        assert_eq!(
            remote_path_from_display("/home/alice"),
            Some("/home/alice".into())
        );
        assert_eq!(remote_path_from_display("C:\\work"), Some("C:/work".into()));
        assert_eq!(remote_path_from_display("rel/path"), None);
    }

    #[test]
    fn drive_letter_display_round_trips() {
        let shown = display_path("10.0.0.2", "C:/work");
        assert_eq!(shown, "//10.0.0.2/C:/work");
        assert_eq!(remote_path_from_display(&shown), Some("C:/work".into()));
    }
}
