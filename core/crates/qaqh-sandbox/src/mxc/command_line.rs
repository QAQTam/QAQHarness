//! Build a Windows command line from an explicit argv, never from a raw shell
//! string. The quoting follows the MSVCRT / `CommandLineToArgvW` rules so the
//! target executable receives the exact argv the caller decided on.

use super::error::MxcError;

/// Join an argv into one Windows command line.
///
/// Rejects an empty argv, an empty program name and embedded NUL characters.
pub(crate) fn join_argv(argv: &[String]) -> Result<String, MxcError> {
    let Some((program, args)) = argv.split_first() else {
        return Err(MxcError::invalid_request(
            "sandbox command argv must not be empty",
        ));
    };
    if program.is_empty() {
        return Err(MxcError::invalid_request(
            "sandbox command program name must not be empty",
        ));
    }
    if argv.iter().any(|arg| arg.contains('\0')) {
        return Err(MxcError::invalid_request(
            "sandbox command arguments must not contain NUL",
        ));
    }
    let mut line = String::new();
    line.push_str(&quote_argument(program));
    for arg in args {
        line.push(' ');
        line.push_str(&quote_argument(arg));
    }
    Ok(line)
}

fn quote_argument(arg: &str) -> String {
    if arg.is_empty() {
        return "\"\"".to_owned();
    }
    let needs_quotes = arg
        .chars()
        .any(|c| matches!(c, ' ' | '\t' | '"' | '\n' | '\r' | '\u{0b}'));
    if !needs_quotes {
        return arg.to_owned();
    }
    let mut out = String::with_capacity(arg.len() + 2);
    out.push('"');
    let mut backslashes = 0usize;
    for ch in arg.chars() {
        match ch {
            '\\' => backslashes += 1,
            '"' => {
                for _ in 0..(backslashes * 2 + 1) {
                    out.push('\\');
                }
                out.push('"');
                backslashes = 0;
            }
            other => {
                for _ in 0..backslashes {
                    out.push('\\');
                }
                backslashes = 0;
                out.push(other);
            }
        }
    }
    for _ in 0..(backslashes * 2) {
        out.push('\\');
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_owned()).collect()
    }

    #[test]
    fn plain_args_are_space_joined() {
        assert_eq!(
            join_argv(&args(&["cmd.exe", "/d", "/c", "echo", "hi"])).expect("line"),
            "cmd.exe /d /c echo hi"
        );
    }

    #[test]
    fn paths_with_spaces_and_quotes_follow_crt_quoting() {
        assert_eq!(
            join_argv(&args(&["cmd.exe", "/d", "/c", "type", "C:\\a b\\f.txt"]))
                .expect("line"),
            "cmd.exe /d /c type \"C:\\a b\\f.txt\""
        );
        assert_eq!(quote_argument("a\"b"), "\"a\\\"b\"");
        assert_eq!(quote_argument("a\\"), "a\\");
        assert_eq!(quote_argument("a b\\"), "\"a b\\\\\"");
        assert_eq!(quote_argument(""), "\"\"");
    }

    #[test]
    fn empty_argv_and_empty_program_fail() {
        assert_eq!(
            join_argv(&[]).expect_err("empty").code(),
            crate::mxc::MxcErrorCode::InvalidRequest
        );
        assert!(join_argv(&args(&["", "x"])).is_err());
        assert!(join_argv(&args(&["cmd.exe", "a\0b"])).is_err());
    }
}
