pub(super) fn mcp_cli(args: &[String]) -> i32 {
    use qaqh_config::mcp_import::{ExternalServer, ExternalSource};
    use qaqh_config_schema::ConfigStore;
    use std::path::Path;

    let args = match args.first().map(String::as_str) {
        Some("import") => &args[1..],
        Some(other) => {
            eprintln!("mcp: unknown subcommand {other:?}; expected import");
            return 2;
        }
        None => {
            eprintln!(
                "usage: qaqh mcp import --from codex|claude|opencode|claude-project|generic [--root DIR] [--exec]"
            );
            return 2;
        }
    };

    let mut from: Option<ExternalSource> = None;
    let mut root: Option<String> = None;
    let mut exec = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--from" => {
                let Some(value) = args.get(i + 1) else {
                    eprintln!(
                        "mcp import: --from requires a value (codex|claude|opencode|claude-project|generic)"
                    );
                    return 2;
                };
                from = Some(match value.as_str() {
                    "codex" => ExternalSource::Codex,
                    "claude" => ExternalSource::ClaudeUser,
                    "opencode" => ExternalSource::Opencode,
                    "claude-project" => ExternalSource::ClaudeProject,
                    "generic" => ExternalSource::Generic,
                    other => {
                        eprintln!("mcp import: unknown source {other:?}");
                        return 2;
                    }
                });
                i += 2;
            }
            "--root" => {
                let Some(value) = args.get(i + 1) else {
                    eprintln!("mcp import: --root requires a directory");
                    return 2;
                };
                root = Some(value.clone());
                i += 2;
            }
            "--exec" => {
                exec = true;
                i += 1;
            }
            other => {
                eprintln!("mcp import: unexpected argument {other}");
                return 2;
            }
        }
    }
    let Some(source) = from else {
        eprintln!(
            "usage: qaqh mcp import --from codex|claude|opencode|claude-project|generic [--root DIR] [--exec]"
        );
        return 2;
    };
    if source == ExternalSource::ClaudeProject && root.is_none() {
        eprintln!("mcp import: claude-project requires --root DIR (project directory)");
        return 2;
    }
    if source == ExternalSource::Generic && root.is_none() {
        eprintln!("mcp import: generic requires --root <path-to-json> (IDE MCP config file)");
        return 2;
    }

    let servers: Vec<ExternalServer> = match source {
        ExternalSource::Codex => {
            let paths = qaqh_config::mcp_import::default_user_paths();
            qaqh_config::mcp_import::scan_codex(&paths.codex)
        }
        ExternalSource::ClaudeUser => {
            let paths = qaqh_config::mcp_import::default_user_paths();
            qaqh_config::mcp_import::scan_claude(&paths.claude, ExternalSource::ClaudeUser)
        }
        ExternalSource::Opencode => {
            let paths = qaqh_config::mcp_import::default_user_paths();
            qaqh_config::mcp_import::scan_opencode(&paths.opencode)
        }
        ExternalSource::ClaudeProject => {
            let path = Path::new(root.as_deref().unwrap_or(".")).join(".mcp.json");
            qaqh_config::mcp_import::scan_claude(&path, ExternalSource::ClaudeProject)
        }
        ExternalSource::Generic => {

            let path = Path::new(root.as_deref().unwrap_or("."));
            qaqh_config::mcp_import::scan_generic_json(path, ExternalSource::Generic)
        }
        ExternalSource::Marketplace => {
            eprintln!("mcp import: marketplace 源走 `qaqh marketplace install`");
            return 2;
        }
    };
    if servers.is_empty() {
        println!("no MCP servers found for source {}", source.from_flag());
        return 0;
    }

    println!(
        "found {} MCP server(s) from {}:",
        servers.len(),
        source.from_flag()
    );
    for server in &servers {
        let endpoint = if server.command.is_empty() {
            format!("url={}", server.url)
        } else {
            format!("command={:?} args={:?}", server.command, server.args)
        };
        println!(
            "  - {} [{endpoint}] env-keys={:?}",
            server.name,
            server.env.keys().collect::<Vec<_>>()
        );
    }
    if !exec {
        println!("(dry-run; re-run with --exec to import)");
        return 0;
    }

    let confirm = |server: &ExternalServer| -> bool {
        if source != ExternalSource::ClaudeProject && source != ExternalSource::Generic {
            return true;
        }
        print!(
            "import {} from external config ({}) (may contain third-party commands)? [y/N] ",
            server.name,
            source.from_flag()
        );
        use std::io::Write as _;
        let _ = std::io::stdout().flush();
        let mut line = String::new();
        if std::io::stdin().read_line(&mut line).is_ok() && line.trim().eq_ignore_ascii_case("y") {
            true
        } else {
            println!("  -> rejected");
            false
        }
    };

    let store = ConfigStore::default_location();
    let secrets = qaqh_config::secrets::SecretStore::default_location();
    let mut config = match qaqh_config::Config::load() {
        Ok(config) => config,
        Err(error) => {
            eprintln!("mcp import: config load failed: {error}");
            return 1;
        }
    };
    let report = match qaqh_config::mcp_import::import_servers(
        &servers,
        &confirm,
        &mut config.mcp,
        &secrets,
    ) {
        Ok(report) => report,
        Err(error) => {
            eprintln!("mcp import: {error}");
            return 1;
        }
    };
    if let Err(error) = config.save_with(&store, &secrets) {
        eprintln!("mcp import: config save failed: {error}");
        return 1;
    }
    println!("imported: {:?}", report.imported);
    if !report.skipped_existing.is_empty() {
        println!(
            "skipped (already configured): {:?}",
            report.skipped_existing
        );
    }
    if !report.rejected.is_empty() {
        println!("rejected (not confirmed): {:?}", report.rejected);
    }
    println!("(config saved; restart daemon or wait for config reload to take effect)");
    0
}
