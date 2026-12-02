
use qaqh_auth::dsaccount::error::DsError;

fn main() {
    qaqh_auth::dsaccount::global::install_default();
    let Some(manager) = qaqh_auth::dsaccount::global::manager() else {
        eprintln!("账号管理器没装配上（取不到凭据位置）");
        return;
    };
    let token = match manager.token() {
        Ok(token) => token,
        Err(error) => {
            eprintln!(
                "本机没有可用凭据：先在应用里登录 DeepSeek 账号再跑这个探针（{}）",
                error.message()
            );
            return;
        }
    };
    println!("凭据：{}（本机已登录）", mask(&token));

    match manager.models() {
        Ok(catalog) => {

            let text = serde_json::to_string_pretty(&catalog)
                .unwrap_or_else(|_| catalog.to_string())
                .replace(&token, "<redacted>");
            println!("\n远端模型目录：\n{text}");
            println!("\n模型数：{}", model_count(&catalog));
        }
        Err(error) => println!("拉取失败：{}", describe(&error)),
    }
}

fn describe(error: &DsError) -> String {
    format!("{:?} / {}", error.code(), error)
}

fn model_count(catalog: &serde_json::Value) -> usize {
    catalog
        .get("data")
        .and_then(|data| data.as_array())
        .map(|entries| entries.len())
        .unwrap_or(0)
}

fn mask(token: &str) -> String {
    let head: String = token.chars().take(4).collect();
    format!("{head}…（{} 字符）", token.chars().count())
}
