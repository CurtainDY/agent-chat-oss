use crate::{
    credentials, error, execution, history, model_catalog, Binding, Harness, Resource, ResourceKind, Result,
    RunMetrics, TokenUsage,
};
use serde_json::{json, Value};
use std::{
    env, fs,
    path::PathBuf,
    process::{Output, Stdio},
    time::{Duration, Instant},
};
use tokio::{io::AsyncWriteExt, process::Command, time::timeout};

pub(crate) fn mcp_config(resource: &Resource) -> Result<Value> {
    let config: Value = serde_json::from_str(&resource.content).map_err(error)?;
    if config
        .get("serverName")
        .and_then(Value::as_str)
        .is_none_or(str::is_empty)
        || !matches!(
            config.get("transport").and_then(Value::as_str),
            Some("stdio" | "http" | "sse")
        )
    {
        return Err("MCP 配置需要 serverName 和有效的 transport".into());
    }
    Ok(config)
}

pub(crate) fn runtime_mcp_config(resource: &Resource) -> Result<Value> {
    let config = mcp_config(resource)?;
    if config["marketplaceSetupRequired"] == true {
        return Err(format!("MCP「{}」需要先补齐本机连接配置", resource.name));
    }
    Ok(config)
}

pub(crate) async fn answer(binding: &Binding, task: Value, access: history::Access) -> (Result<String>, RunMetrics) {
    answer_using(binding, task, None, Duration::from_secs(300), Some(access)).await
}

pub(crate) async fn answer_with_token(
    binding: &Binding,
    task: Value,
    draft_token: Option<&str>,
    deadline: Duration,
) -> (Result<String>, RunMetrics) {
    answer_using(binding, task, draft_token, deadline, None).await
}

async fn answer_using(binding: &Binding, task: Value, draft_token: Option<&str>, deadline: Duration,
    access: Option<history::Access>) -> (Result<String>, RunMetrics) {
    let start = Instant::now();
    let mut tokens = None;
    let mut details = None;
    let result = timeout(deadline, execute(binding, task, draft_token, &mut tokens, &mut details, access))
        .await
        .unwrap_or_else(|_| Err(format!("模型运行超过 {} 秒", deadline.as_secs())));
    (
        result,
        RunMetrics {
            model: format!(
                "{}/{}",
                provider_route(&binding.model.provider, binding.model.subscription),
                binding.model.model
            ),
            elapsed_ms: start.elapsed().as_millis().try_into().unwrap_or(u64::MAX),
            tokens,
            execution: details,
        },
    )
}

pub(crate) fn provider_route(provider: &str, subscription: bool) -> &str {
    if subscription && provider == "codex" {
        "openai-codex"
    } else {
        provider
    }
}

pub(crate) fn bypass_loopback_proxy(command: &mut Command) {
    let current = env::var("NO_PROXY").unwrap_or_default();
    let lowercase = env::var("no_proxy").unwrap_or_default();
    let exclusions = format!("{current},{lowercase},localhost,127.0.0.1,::1");
    command.env("NO_PROXY", &exclusions).env("no_proxy", exclusions);
}

pub(crate) fn launch_command(harness: &Harness) -> Result<Command> {
    if !harness.program.as_os_str().is_empty() {
        let mut command = Command::new(&harness.program);
        command.args(&harness.args);
        return Ok(command);
    }
    if let Some(entry) = env::var_os("AGENT_CHAT_DSH_ENTRY").map(PathBuf::from) {
        if !entry.is_absolute() || !entry.is_file() {
            return Err("AGENT_CHAT_DSH_ENTRY 须指向 DeepSeekHarness 的本机绝对入口路径".into());
        }
        let mut command = Command::new("node");
        command.arg(entry);
        return Ok(command);
    }

    let lookup = env::var_os("PATH").unwrap_or_default();
    let paths: Vec<PathBuf> = env::split_paths(&lookup)
        .filter(|path| path.is_absolute())
        .collect();
    #[cfg(windows)]
    for path in &paths {
        let executable = path.join("dsh.exe");
        if executable.is_file() {
            return Ok(Command::new(executable));
        }
        let entry = path.join("node_modules/@deepseek-ai/dsh/lib/bin.js");
        if path.join("dsh.cmd").is_file() && entry.is_file() {
            if let Some(node) = std::iter::once(path)
                .chain(&paths)
                .map(|directory| directory.join("node.exe"))
                .find(|candidate| candidate.is_file())
            {
                let mut command = Command::new(node);
                command.arg(entry);
                return Ok(command);
            }
        }
    }
    #[cfg(not(windows))]
    if let Some(executable) = paths
        .iter()
        .map(|path| path.join("dsh"))
        .find(|candidate| candidate.is_file())
    {
        return Ok(Command::new(executable));
    }
    Err("找不到 DeepSeekHarness。请安装 DSH 并加入 PATH，或在模型配置中填写启动程序。".into())
}

async fn execute(
    binding: &Binding,
    task: Value,
    draft_token: Option<&str>,
    tokens: &mut Option<TokenUsage>,
    details: &mut Option<execution::Details>,
    access: Option<history::Access>,
) -> Result<String> {
    let text_step = match task["operation"].as_str() {
        Some("plan") if task["phase"] == "initial" => Some("initial"),
        Some("plan") => Some("plan"),
        Some("summarize") => Some("summarize"),
        Some("worker") if task["use_tools"] == false => Some("reply"),
        _ => None,
    };
    let isolation = tempfile::tempdir().map_err(error)?;
    let workspace = isolation.path().join("work");
    fs::create_dir(&workspace).map_err(error)?;
    let mut prepared = binding.clone();
    if text_step.is_none() { crate::local_resources::stage_skills(&mut prepared, &workspace)?; }
    else { for resource in &mut prepared.resources { resource.source_dir = None; } }
    let message = task_prompt(&prepared, task);
    *details = Some(execution::metrics_details(binding, &message, text_step.is_none()));
    let patch = isolation.path().join("runtime.cordis.yml");
    let mut servers = binding
        .resources
        .iter()
        .filter(|r| text_step.is_none() && matches!(r.kind, ResourceKind::Mcp))
        .enumerate()
        .map(|(i, resource)| {
            Ok(json!({
                "id": format!("chat-mcp-{i}"),
                "name": "@deepseek-ai/dsh-mcp-client",
                "config": runtime_mcp_config(resource)?
            }))
        })
        .collect::<Result<Vec<_>>>()?;
    let history = match access {
        Some(access) if text_step.is_none() => Some(history::Server::launch(access).await?),
        _ => None,
    };
    if let Some(server) = &history {
        servers.push(json!({"id":"chat-history-mcp","name":"@deepseek-ai/dsh-mcp-client","config":server.config()}));
    }
    if binding.model.engine == crate::Engine::Pi {
        let (text, usage) = crate::pi_runtime::run(
            &binding.model, message, draft_token, &workspace, servers, text_step.is_none(), details,
        ).await?;
        *tokens = usage;
        return Ok(text);
    }
    if binding.model.engine == crate::Engine::ClaudeCode {
        let (text, usage) = crate::claude_runtime::run(
            &binding.model, message, &workspace, servers, text_step.is_none(), details,
        ).await?;
        *tokens = usage;
        return Ok(text);
    }
    let mut command = launch_command(&binding.harness)?;
    bypass_loopback_proxy(&mut command);
    let provider = provider_route(&binding.model.provider, binding.model.subscription);
    let mut overlay = vec![json!({
        "id": "agent-default-model",
        "config": { "provider": provider, "model": binding.model.model }
    })];
    if binding.model.subscription && provider == "openai-codex" {
        overlay.extend(
            model_catalog::codex_execution_overlay(&binding.harness, &binding.model.model).await?,
        );
    }
    let custom_address = binding.model.endpoint.as_deref().map(crate::compatible::endpoint).transpose()?;
    let compatible_token = custom_address.as_ref().map(|address|
        crate::compatible::token(address, binding.model.credential_env.as_deref(), draft_token)
    ).transpose()?.flatten();
    if let Some(address) = &custom_address {
        command.env("AGENT_CHAT_COMPATIBLE_API_KEY", compatible_token.as_deref().unwrap_or("local"));
        overlay.push(crate::compatible::overlay(&binding.model, address));
    }
    let stored_token = if draft_token.is_none() && custom_address.is_none() {
        credentials::minimax_token(&binding.model.provider)?
    } else {
        None
    };
    let token = if custom_address.is_none() { draft_token.or(stored_token.as_deref()) } else { None };
    if let Some(token) = token {
        command.env("MINIMAX_API_KEY", token);
    }
    let has_minimax_token =
        token.is_some() || env::var_os("MINIMAX_API_KEY").is_some_and(|key| !key.is_empty());
    if let Some(provider) = minimax_provider(&binding.model.provider, &binding.model.model)
        .filter(|_| has_minimax_token)
    {
        overlay.push(provider);
    }
    if !servers.is_empty() {
        overlay.push(json!({ "insert": servers }));
    }
    if let Some(step) = text_step {
        fs::write(
            isolation.path().join("dsh-plan.mjs"),
            include_str!("dsh_plan.mjs"),
        )
        .map_err(error)?;
        overlay.push(json!({
            "insert": [{ "id": "agent-chat-plan", "name": "./dsh-plan.mjs" }]
        }));
        command.env("AGENT_CHAT_TEXT_STEP", step);
    }
    fs::write(&patch, serde_json::to_vec(&overlay).map_err(error)?).map_err(error)?;

    command
        .args(["--profile", &binding.harness.profile, "--patch"])
        .arg(&patch)
        .args([
            "--json",
            "--permission-mode",
            if text_step.is_some() { "read-only" } else { "workspace-write" },
            "--approval-policy",
            "never",
            "-",
        ])
        .current_dir(&workspace);
    let (output, completed) = run_dsh_process(command, message).await?;
    let events = String::from_utf8_lossy(&output.stdout);
    if let Some(details) = details {
        details.observe(&events, &workspace);
    }
    let (text, usage) = parse_run_events(&events);
    *tokens = usage;
    let failure = final_error(&events);
    if completed && failure.is_none() {
        return text.filter(|value| !value.trim().is_empty())
            .ok_or_else(|| "DSH 没有返回最终回复".into());
    }
    finish_output(output, text, token.or(compatible_token.as_deref()), failure.as_deref())
}

fn task_prompt(binding: &Binding, task: Value) -> String {
    let materials: Vec<_> = binding
        .resources
        .iter()
        .filter(|resource| !matches!(resource.kind, ResourceKind::Mcp))
        .collect();
    json!({
        "role": binding.role.name,
        "role_instructions": binding.role.instructions,
        "project_directory": binding.project_directory,
        "materials": materials,
        "request": task
    })
    .to_string()
}

pub(crate) async fn run_process(mut command: Command, message: String, harness: &str) -> Result<Output> {
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x08000000);
    let mut child = command
        .spawn()
        .map_err(|e| format!("启动 {harness} 失败：{e}"))?;
    let mut stdin = child.stdin.take().ok_or("无法打开 Harness 标准输入")?;
    let (sent, output) = tokio::join!(
        async move { stdin.write_all(message.as_bytes()).await },
        child.wait_with_output()
    );
    let output = output.map_err(error)?;
    if output.status.success() {
        sent.map_err(error)?;
    }
    Ok(output)
}

fn completed_final(line: &[u8]) -> bool {
    let Ok(event) = serde_json::from_slice::<Value>(line) else { return false };
    event["type"] == "final"
        && event["text"].as_str().is_some_and(|text| !text.trim().is_empty())
        && (event["reason"] == "completed" || event["reason"]["kind"] == "completed")
}

async fn run_dsh_process(mut command: Command, message: String) -> Result<(Output, bool)> {
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
    command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x08000000);
    let mut child = command.spawn().map_err(|reason| format!("启动 DSH 失败：{reason}"))?;
    let mut stdin = child.stdin.take().ok_or("无法打开 DSH 标准输入")?;
    let mut stdout = BufReader::new(child.stdout.take().ok_or("无法打开 DSH 标准输出")?);
    let mut stderr = child.stderr.take().ok_or("无法打开 DSH 错误输出")?;
    let (sent, result) = tokio::join!(async move { stdin.write_all(message.as_bytes()).await }, async {
        let mut bytes = Vec::new();
        let mut line = Vec::new();
        let mut diagnostics = Vec::new();
        let terminal = tokio::select! {
            result = async {
                loop {
                    line.clear();
                    if stdout.read_until(b'\n', &mut line).await? == 0 {
                        return Ok::<_, std::io::Error>(None);
                    }
                    bytes.extend_from_slice(&line);
                    if completed_final(&line) { return Ok(Some(true)); }
                    if let Ok(event) = serde_json::from_slice::<Value>(&line) {
                        if event["type"] == "final" || (event["type"] == "error" && event["message"].is_string()) {
                            return Ok(Some(false));
                        }
                    }
                }
            } => result?,
            result = async {
                let mut buffer = [0; 8192];
                loop {
                    let count = stderr.read(&mut buffer).await?;
                    if count == 0 { return std::future::pending::<std::io::Result<Option<bool>>>().await; }
                    diagnostics.extend_from_slice(&buffer[..count]);
                    if diagnostics.len() > 65_536 {
                        diagnostics.drain(..diagnostics.len() - 65_536);
                    }
                }
            } => result?,
        };
        let status = if terminal.is_some() {
            match timeout(Duration::from_secs(2), child.wait()).await {
                Ok(status) => status?,
                Err(_) => { child.start_kill()?; child.wait().await? }
            }
        } else {
            child.wait().await?
        };
        Ok::<_, std::io::Error>((Output { status, stdout: bytes, stderr: diagnostics }, terminal == Some(true)))
    });
    let (output, completed) = result.map_err(error)?;
    if !completed && output.status.success() { sent.map_err(error)?; }
    Ok((output, completed))
}

fn finish_output(
    output: Output,
    text: Option<String>,
    token: Option<&str>,
    failure: Option<&str>,
) -> Result<String> {
    if !output.status.success() || failure.is_some() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stderr = failure.unwrap_or(&stderr);
        let sanitized = token.map(|secret| stderr.replace(secret, "[令牌已隐藏]"));
        let stderr = sanitized.as_deref().unwrap_or(stderr);
        let diagnostic = stderr
            .lines()
            .rev()
            .find(|line| !line.trim().is_empty() && !line.contains("reasoning:"));
        if diagnostic.is_some_and(|line| line.contains("unknown option") && line.contains("--json")) {
            return Err("当前 DSH 版本的 headless 不支持 --json，请更新 DeepSeekHarness 或在模型中选择支持该参数的 DSH。".into());
        }
        return Err(format!(
            "DSH 运行失败（{}）{}",
            output.status,
            diagnostic
                .map(|line| format!("：{}", line.chars().take(500).collect::<String>()))
                .unwrap_or_default()
        ));
    }
    text.filter(|value| !value.trim().is_empty())
        .map(|value| value.trim().to_owned())
        .ok_or_else(|| "DSH 没有返回最终回复".into())
}

fn final_error(events: &str) -> Option<String> {
    let terminal = events
        .lines()
        .rev()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .find(|event| matches!(event["type"].as_str(), Some("final" | "error")))?;
    if terminal["type"] == "error" {
        return terminal["message"].as_str().map(str::to_owned);
    }
    let failure = &terminal["reason"]["error"];
    let message = failure["message"].as_str()?;
    Some(match failure["code"].as_str() {
        Some(code) => format!("{code}: {message}"),
        None => message.to_owned(),
    })
}

pub(crate) fn parse_run_events(output: &str) -> (Option<String>, Option<TokenUsage>) {
    let mut answer = None;
    let mut usage = TokenUsage::default();
    let mut steps_started = 0;
    let mut steps_ended = 0;
    let mut complete_usage = true;
    for event in output
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
    {
        match (event["type"].as_str(), event["phase"].as_str()) {
            (Some("final"), _) => answer = event["text"].as_str().map(str::to_owned),
            (Some("status"), Some("step_start")) => steps_started += 1,
            (Some("status"), Some("step_end")) => {
                steps_ended += 1;
                let data = &event["usage"];
                let input = data["inputTokens"]
                    .as_u64()
                    .and_then(|num| usage.input.checked_add(num));
                let output = data["outputTokens"]
                    .as_u64()
                    .and_then(|num| usage.output.checked_add(num));
                if let (Some(input), Some(output)) = (input, output) {
                    usage = TokenUsage { input, output };
                } else {
                    complete_usage = false;
                }
            }
            _ => {}
        }
    }
    (
        answer,
        (steps_ended > 0 && steps_started <= steps_ended && complete_usage).then_some(usage),
    )
}

fn minimax_provider(provider: &str, model: &str) -> Option<Value> {
    let host = match provider {
        "minimax" => "https://api.minimax.io",
        "minimax-cn" => "https://api.minimaxi.com",
        _ => return None,
    };
    let (api, path) = if model == "MiniMax-M3.1-Flash" {
        // The model requires adaptive thinking. The OpenAI-compatible route can use its default effort.
        ("openai-completions", "/v1")
    } else {
        ("anthropic-messages", "/anthropic")
    };
    Some(json!({
        "id": "llm-pi-ai",
        "config": { "providers": { (provider): {
            "api": api, "baseURL": format!("{host}{path}"),
            "apiKeyEnv": "MINIMAX_API_KEY", "models": [{ "id": model }]
        }}}
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routes_legacy_codex_subscription_models_to_the_dsh_provider() {
        assert_eq!(provider_route("codex", true), "openai-codex");
        assert_eq!(provider_route("codex-custom", true), "codex-custom");
        assert_eq!(provider_route("codex", false), "codex");
    }

    #[test]
    fn parses_exact_final_reply_and_sums_only_reported_step_tokens() {
        let events = r#"
{"type":"status","phase":"step_start"}
{"type":"text","text":"intermediate"}
{"type":"status","phase":"step_end","usage":{"inputTokens":120,"outputTokens":30}}
{"type":"status","phase":"step_start"}
{"type":"status","phase":"step_end","usage":{"inputTokens":80,"outputTokens":12}}
{"type":"final","reason":"completed","text":"回复"}
"#;
        let (answer, usage) = parse_run_events(events);
        assert_eq!(answer.as_deref(), Some("回复"));
        assert_eq!(
            usage,
            Some(TokenUsage {
                input: 200,
                output: 42
            })
        );
        let incomplete = events.replace(r#","usage":{"inputTokens":80,"outputTokens":12}"#, "");
        assert_eq!(parse_run_events(&incomplete).1, None);
        assert_eq!(
            parse_run_events(r#"{"type":"final","text":"no metrics"}"#).1,
            None
        );
    }

    #[tokio::test]
    async fn keeps_a_completed_reply_when_dsh_lingers() {
        let mut command = Command::new("node");
        command.args(["-e", r#"
            const fs = require("node:fs");
            fs.readFileSync(0);
            console.log(JSON.stringify({type:"final", reason:"completed", text:"完整回复"}));
            setInterval(() => {}, 1000);
        "#]);
        let (output, completed) = timeout(Duration::from_secs(8), run_dsh_process(command, "test".into()))
            .await.unwrap().unwrap();
        assert!(completed);
        assert_eq!(parse_run_events(&String::from_utf8_lossy(&output.stdout)).0.as_deref(), Some("完整回复"));
        assert!(!completed_final(br#"{"type":"final","reason":{"error":{"code":"UNKNOWN_MODEL"}},"text":"partial"}"#));
    }
}
