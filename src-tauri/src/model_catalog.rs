use crate::{error, harness::launch_command, Harness, Result};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{fs, process::Stdio, time::Duration};
use tokio::{sync::Mutex, time::timeout};

const MARKER: &str = "AGENT_CHAT_DSH_CATALOG ";
const AUTH_MARKER: &str = "AGENT_CHAT_DSH_AUTH ";
static AUTHORIZATION: Mutex<()> = Mutex::const_new(());

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SubscriptionGrants {
    native_subscription: bool,
    plugin_subscription: bool,
}

impl SubscriptionGrants {
    fn route(&self) -> Option<&'static str> {
        if self.plugin_subscription {
            Some("plugin")
        } else if self.native_subscription {
            Some("native")
        } else {
            None
        }
    }
}

pub(crate) fn native_overlay(model: Option<&str>) -> Vec<Value> {
    let profile = match model {
        Some(id) => json!({ "models": [{ "id": id }] }),
        None => json!({}),
    };
    vec![
        json!({ "id": "codex-subscription", "disabled": true }),
        json!({ "id": "authorization", "disabled": false }),
        json!({ "id": "llm-pi-ai", "disabled": false, "config": {
            "providers": { "openai-codex": profile }
        }}),
    ]
}

#[tauri::command]
pub(crate) async fn codex_catalog(harness: Option<Harness>, provider: String) -> Result<Value> {
    let harness = harness.unwrap_or_default();
    timeout(Duration::from_secs(20), async {
        let mut result = read_catalog(&harness, &provider, false, false).await?;
        if provider == "openai-codex" {
            let grants: SubscriptionGrants =
                serde_json::from_value(result.clone()).map_err(error)?;
            let route = grants.route();
            if route == Some("native") {
                result = read_catalog(&harness, &provider, true, false).await?;
            }
            result["subscription"] = json!(route.is_some());
            result["subscriptionRoute"] = json!(route);
        }
        Ok(result)
    })
    .await
    .map_err(|_| "读取 DSH 订阅目录超时".to_owned())?
}

pub(crate) async fn codex_execution_overlay(harness: &Harness, model: &str) -> Result<Vec<Value>> {
    let state = timeout(
        Duration::from_secs(20),
        read_catalog(harness, "openai-codex", false, true),
    )
    .await
    .map_err(|_| "检查 DSH 订阅授权超时".to_owned())??;
    let grants: SubscriptionGrants = serde_json::from_value(state).map_err(error)?;
    let mut overlay = vec![json!({ "id": "credentials", "disabled": false })];
    match grants.route() {
        Some("native") => overlay.extend(native_overlay(Some(model))),
        Some("plugin") => {}
        _ => return Err("当前 DSH 配置没有原生或订阅插件授权，模型请求未发送。".into()),
    }
    Ok(overlay)
}

#[tauri::command]
pub(crate) async fn authorize_dsh_codex(harness: Option<Harness>) -> Result<()> {
    let _attempt = AUTHORIZATION
        .try_lock()
        .map_err(|_| "DSH 已经在等待浏览器完成授权")?;
    let mut config = native_overlay(None);
    let stdout = timeout(
        Duration::from_secs(300),
        run_dsh_plugin(
            &harness.unwrap_or_default(),
            include_str!("dsh_authorize.mjs"),
            &mut config,
            &[("PI_OAUTH_CALLBACK_HOST", "127.0.0.1")],
        ),
    )
    .await
    .map_err(|_| "DSH 在五分钟内未收到浏览器授权回调".to_owned())??;
    decode_authorization(&stdout)
}

fn decode_authorization(stdout: &str) -> Result<()> {
    let result = stdout.lines().rev().find_map(|line| {
        line.strip_prefix(AUTH_MARKER)
            .filter(|status| *status != "browser-opened" && !status.starts_with("callback-"))
    });
    match result {
        Some("authorized") => Ok(()),
        Some("browser-error") => Err("无法打开系统浏览器".into()),
        Some("cancelled") => Err("DSH 授权已取消".into()),
        Some("timeout") => Err("DSH 未收到浏览器授权回调".into()),
        Some("failed-after-callback") => Err("DSH 收到了回调，但 OpenAI 授权未完成".into()),
        Some("NO_FLOW") => Err("当前 DSH 版本没有提供原生 Codex 授权流程".into()),
        _ => Err("DSH 未确认新的 Codex 授权已保存".into()),
    }
}

async fn read_catalog(
    harness: &Harness,
    provider: &str,
    native: bool,
    grants_only: bool,
) -> Result<Value> {
    let mut config = Vec::new();
    if native {
        config.extend(native_overlay(None));
    }
    let stdout = run_dsh_plugin(
        harness,
        include_str!("dsh_catalog.mjs"),
        &mut config,
        &[
            ("AGENT_CHAT_CATALOG_PROVIDER", provider),
            (
                "AGENT_CHAT_DSH_GRANTS_ONLY",
                if grants_only { "1" } else { "0" },
            ),
        ],
    )
    .await?;
    decode_catalog(&stdout)
}

async fn run_dsh_plugin(
    harness: &Harness,
    plugin: &str,
    config: &mut Vec<Value>,
    environment: &[(&str, &str)],
) -> Result<String> {
    let workspace = tempfile::tempdir().map_err(error)?;
    let script = workspace.path().join("agent-chat.mjs");
    let patch = workspace.path().join("agent-chat.cordis.yml");
    fs::write(script, plugin).map_err(error)?;
    config.extend([
        json!({ "id": "credentials", "disabled": false }),
        json!({ "id": "headless-runner", "disabled": true }),
        json!({ "insert": [{ "id": "agent-chat-model-settings", "name": "./agent-chat.mjs" }] }),
    ]);
    fs::write(&patch, serde_json::to_vec(&config).map_err(error)?).map_err(error)?;

    let mut command = launch_command(harness)?;
    command
        .args(["--profile", &harness.profile, "--patch"])
        .arg(patch)
        .envs(environment.iter().copied())
        .current_dir(workspace.path())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x08000000);
    let output = command
        .output()
        .await
        .map_err(|e| format!("无法启动 DSH：{e}"))?;
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn decode_catalog(output: &str) -> Result<Value> {
    let line = output
        .lines()
        .rev()
        .find_map(|line| line.strip_prefix(MARKER))
        .ok_or("当前 DSH 配置未返回订阅目录，请确认它支持 Headless 和订阅插件")?;
    let value: Value = serde_json::from_str(line).map_err(error)?;
    if let Some(error) = value["error"].as_str() {
        return Err(format!("DSH 订阅目录不可用（{error}）"));
    }
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_only_dsh_catalog_payload() {
        let found = decode_catalog(
            "other diagnostic\nAGENT_CHAT_DSH_CATALOG {\"subscription\":false,\"models\":[]}",
        )
        .unwrap();
        assert_eq!(found["subscription"], false);
        assert!(decode_catalog("AGENT_CHAT_DSH_CATALOG {\"error\":\"NO_ADAPTER\"}").is_err());
    }

    #[test]
    fn selects_an_existing_grant_and_keeps_plugin_priority() {
        let grants = |native_subscription, plugin_subscription| SubscriptionGrants {
            native_subscription,
            plugin_subscription,
        };
        assert_eq!(grants(false, false).route(), None);
        assert_eq!(grants(true, false).route(), Some("native"));
        assert_eq!(grants(false, true).route(), Some("plugin"));
        assert_eq!(grants(true, true).route(), Some("plugin"));
    }

    #[test]
    fn authorization_only_succeeds_on_dsh_commit_confirmation() {
        assert!(decode_authorization("AGENT_CHAT_DSH_AUTH callback-200").is_err());
        assert!(decode_authorization(concat!(
            "AGENT_CHAT_DSH_AUTH authorized\n",
            "AGENT_CHAT_DSH_AUTH callback-200\n",
        ))
        .is_ok());
    }
}
