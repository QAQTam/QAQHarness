pub(super) fn marketplace_cli(args: &[String]) -> i32 {
    use crate::marketplace::installer::{self, HostTarget};
    use crate::marketplace::manifest;
    use crate::marketplace::registry;

    fn home_dir() -> Option<std::path::PathBuf> {
        std::env::var_os("USERPROFILE")
            .or_else(|| std::env::var_os("HOME"))
            .map(std::path::PathBuf::from)
            .filter(|path| !path.as_os_str().is_empty())
    }

    fn flag(args: &[String], name: &str) -> Option<String> {
        args.iter()
            .position(|a| a == name)
            .and_then(|i| args.get(i + 1).cloned())
    }

    fn has(args: &[String], name: &str) -> bool {
        args.iter().any(|a| a == name)
    }

    let Some(sub) = args.first().map(String::as_str) else {
        eprintln!("usage: qaqh marketplace add|list|remove|update|install ...（见模块注）");
        return 2;
    };
    let Some(home) = home_dir() else {
        eprintln!("marketplace: 无法定位用户主目录（USERPROFILE/HOME）");
        return 1;
    };
    let rest = &args[1..];

    match sub {
        "add" => {
            let (Some(name), url, local) = (
                flag(rest, "--name"),
                flag(rest, "--url"),
                flag(rest, "--local"),
            ) else {
                eprintln!("marketplace add: --name 必填，--url/--local 二选一");
                return 2;
            };
            match registry::add(
                &home,
                &name,
                &url.unwrap_or_default(),
                &local.unwrap_or_default(),
            ) {
                Ok(entry) => {
                    println!("marketplace {:?} 已注册", entry.name);
                    0
                }
                Err(error) => {
                    eprintln!("marketplace add: {error}");
                    1
                }
            }
        }
        "list" => {
            let rows = registry::list_with_manifests(&home);
            if rows.is_empty() {
                println!("(no marketplaces; add one first)");
                return 0;
            }
            for (entry, manifest) in &rows {
                match manifest {
                    Ok(m) => {
                        println!(
                            "{} [{}]",
                            entry.name,
                            if entry.local.is_empty() {
                                "url"
                            } else {
                                "local"
                            }
                        );
                        for plugin in &m.plugins {
                            println!(
                                "  - {:?} v={} [{}] {}",
                                plugin.name,
                                if plugin.version.is_empty() {
                                    "-"
                                } else {
                                    &plugin.version
                                },
                                if plugin.category.is_empty() {
                                    "-"
                                } else {
                                    &plugin.category
                                },
                                plugin.description,
                            );
                        }
                    }
                    Err(error) => println!("{} [清单不可读: {error}]", entry.name),
                }
            }
            0
        }
        "remove" => {
            let Some(name) = flag(rest, "--name") else {
                eprintln!("marketplace remove: --name 必填");
                return 2;
            };
            match registry::remove(&home, &name) {
                Ok(()) => {
                    println!("marketplace {name:?} 已注销（缓存已删）");
                    0
                }
                Err(error) => {
                    eprintln!("marketplace remove: {error}");
                    1
                }
            }
        }
        "update" => {
            let Some(name) = flag(rest, "--name") else {
                eprintln!("marketplace update: --name 必填");
                return 2;
            };
            match registry::update(&home, &name) {
                Ok(()) => {
                    println!("marketplace {name:?} 已更新");
                    0
                }
                Err(error) => {
                    eprintln!("marketplace update: {error}");
                    1
                }
            }
        }
        "install" => {
            let (Some(marketplace_name), Some(plugin_name), Some(target_flag)) = (
                flag(rest, "--marketplace"),
                flag(rest, "--plugin"),
                flag(rest, "--target"),
            ) else {
                eprintln!("marketplace install: --marketplace/--plugin/--target 必填");
                return 2;
            };
            let exec = has(rest, "--exec");
            let Ok(target) = HostTarget::from_flag(&target_flag) else {
                eprintln!("marketplace install: {target_flag}");
                return 2;
            };
            let market_root = match registry::resolve_root(&home, &marketplace_name) {
                Ok(root) => root,
                Err(error) => {
                    eprintln!("marketplace install: {error}");
                    return 1;
                }
            };
            let manifest = match manifest::load_manifest(&market_root) {
                Ok(manifest) => manifest,
                Err(error) => {
                    eprintln!("marketplace install: {error}");
                    return 1;
                }
            };
            let Some(entry) = manifest.plugins.iter().find(|p| p.name == plugin_name) else {
                eprintln!(
                    "marketplace install: 插件 {plugin_name:?} 不在市场 {marketplace_name:?} 清单中"
                );
                return 1;
            };
            let plan = match installer::plan(entry, &market_root, target, &home, &marketplace_name)
            {
                Ok(plan) => plan,
                Err(error) => {
                    eprintln!("marketplace install: {error}");
                    return 1;
                }
            };
            if !exec {
                println!("install plan ({} -> {}):", entry.name, target.flag());
                for line in plan.describe() {
                    println!("  {line}");
                }
                println!("(dry-run; re-run with --exec)");
                return 0;
            }

            let secrets = qaqh_config::secrets::SecretStore::default_location();
            let report = if target == HostTarget::Qaqh {
                use qaqh_config_schema::ConfigStore;
                let store = ConfigStore::default_location();
                let mut config = match qaqh_config::Config::load() {
                    Ok(config) => config,
                    Err(error) => {
                        eprintln!("marketplace install: config load failed: {error}");
                        return 1;
                    }
                };
                let report = match installer::execute(
                    &plan,
                    &|server| {
                        print!(
                            "import MCP server {:?} from marketplace (third-party content)? [y/N] ",
                            server.name
                        );
                        use std::io::Write as _;
                        let _ = std::io::stdout().flush();
                        let mut line = String::new();
                        std::io::stdin().read_line(&mut line).is_ok()
                            && line.trim().eq_ignore_ascii_case("y")
                    },
                    &mut config.mcp,
                    &secrets,
                    &home,
                ) {
                    Ok(report) => report,
                    Err(error) => {
                        eprintln!("marketplace install: {error}");
                        return 1;
                    }
                };
                if let Err(error) = config.save_with(&store, &secrets) {
                    eprintln!("marketplace install: config save failed: {error}");
                    return 1;
                }
                report
            } else {

                let mut unused = qaqh_config::config::McpConfig::default();
                match installer::execute(&plan, &|_| true, &mut unused, &secrets, &home) {
                    Ok(report) => report,
                    Err(error) => {
                        eprintln!("marketplace install: {error}");
                        return 1;
                    }
                }
            };
            if !report.copied_skills.is_empty() {
                println!("installed skills: {:?}", report.copied_skills);
            }
            if !report.imported_servers.is_empty() {
                println!("imported MCP servers: {:?}", report.imported_servers);
            }
            if !report.skipped_existing.is_empty() {
                println!(
                    "skipped (already configured): {:?}",
                    report.skipped_existing
                );
            }
            if !report.rejected.is_empty() {
                println!("rejected (not confirmed): {:?}", report.rejected);
            }
            println!("(restart daemon / re-open host session to take effect)");
            0
        }
        "installed" => {
            let records = match installer::installed_list(&home) {
                Ok(records) => records,
                Err(error) => {
                    eprintln!("marketplace installed: {error}");
                    return 1;
                }
            };
            let filter = flag(rest, "--target");
            let mut shown = 0;
            for record in &records {
                if let Some(target) = &filter
                    && record.target != *target
                {
                    continue;
                }
                shown += 1;
                println!(
                    "{} [{}] marketplace={} skills={:?} mcp={:?}",
                    record.plugin,
                    record.target,
                    record.marketplace,
                    record.skills,
                    record.mcp_servers
                );
            }
            if shown == 0 {
                println!("(no installed plugins)");
            }
            0
        }
        "uninstall" => {
            let (Some(plugin_name), Some(target_flag)) =
                (flag(rest, "--plugin"), flag(rest, "--target"))
            else {
                eprintln!("marketplace uninstall: --plugin/--target 必填");
                return 2;
            };
            let exec = has(rest, "--exec");
            let Ok(target) = HostTarget::from_flag(&target_flag) else {
                eprintln!("marketplace uninstall: {target_flag}");
                return 2;
            };
            let plan = match installer::uninstall_plan(&home, &plugin_name, target, &home) {
                Ok(plan) => plan,
                Err(error) => {
                    eprintln!("marketplace uninstall: {error}");
                    return 1;
                }
            };
            if !exec {
                println!("uninstall plan ({} -> {}):", plugin_name, target.flag());
                for line in plan.describe() {
                    println!("  {line}");
                }
                println!("(dry-run; re-run with --exec)");
                return 0;
            }
            let secrets = qaqh_config::secrets::SecretStore::default_location();
            let report = if target == HostTarget::Qaqh {
                use qaqh_config_schema::ConfigStore;
                let store = ConfigStore::default_location();
                let mut config = match qaqh_config::Config::load() {
                    Ok(config) => config,
                    Err(error) => {
                        eprintln!("marketplace uninstall: config load failed: {error}");
                        return 1;
                    }
                };
                let report =
                    match installer::uninstall_execute(&plan, &mut config.mcp, &secrets, &home) {
                        Ok(report) => report,
                        Err(error) => {
                            eprintln!("marketplace uninstall: {error}");
                            return 1;
                        }
                    };
                if let Err(error) = config.save_with(&store, &secrets) {
                    eprintln!("marketplace uninstall: config save failed: {error}");
                    return 1;
                }
                report
            } else {
                let mut unused = qaqh_config::config::McpConfig::default();
                match installer::uninstall_execute(&plan, &mut unused, &secrets, &home) {
                    Ok(report) => report,
                    Err(error) => {
                        eprintln!("marketplace uninstall: {error}");
                        return 1;
                    }
                }
            };
            if !report.removed_skills.is_empty() {
                println!("removed skills: {:?}", report.removed_skills);
            }
            if !report.removed_servers.is_empty() {
                println!("removed MCP servers: {:?}", report.removed_servers);
            }
            if !report.removed_secrets.is_empty() {
                println!("removed secrets: {:?}", report.removed_secrets);
            }
            println!("(restart daemon / re-open host session to take effect)");
            0
        }
        other => {
            eprintln!("marketplace: unknown subcommand {other:?}");
            2
        }
    }
}
