#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod credentials;
mod compatible;
mod pi_runtime;
mod claude_runtime;
mod updates;
mod execution;
mod harness;
mod history;
mod local_resources;
mod marketplace;
mod model_catalog;
mod project_tasks;
mod schedule;
mod topology;

use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Write,
    path::PathBuf,
    sync::Mutex,
};
use tauri::Manager;

type Result<T> = std::result::Result<T, String>;
type Id = String;

fn error(value: impl std::fmt::Display) -> String {
    value.to_string()
}
fn id() -> Id {
    uuid::Uuid::new_v4().to_string()
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct Config {
    harnesses: BTreeMap<Id, Harness>,
    models: BTreeMap<Id, Model>,
    resources: BTreeMap<Id, Resource>,
    roles: BTreeMap<Id, Role>,
    projects: BTreeMap<Id, Project>,
    chats: BTreeMap<Id, Chat>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Harness {
    name: String,
    program: PathBuf,
    args: Vec<String>,
    profile: String,
}

impl Default for Harness {
    fn default() -> Self {
        Self {
            name: "DeepSeekHarness".into(),
            program: PathBuf::new(),
            args: vec![],
            profile: "headless".into(),
        }
    }
}

impl Harness {
    fn validate(&self) -> Result<()> {
        let automatic = self.program.as_os_str().is_empty();
        if (!automatic && !self.program.is_absolute())
            || (automatic && !self.args.is_empty())
            || self.profile.trim().is_empty()
        {
            return Err("请填写 DSH profile。手动配置时须填写启动程序的绝对路径。".into());
        }
        Ok(())
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct Model {
    name: String,
    provider: String,
    model: String,
    subscription: bool,
    #[serde(default)]
    harness: Option<Harness>,
    #[serde(default)]
    harness_id: Option<Id>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    endpoint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    credential_env: Option<String>,
    #[serde(default)]
    engine: Engine,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Engine { #[default] Dsh, Pi, ClaudeCode }

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum ResourceKind {
    Skill,
    Mcp,
    Knowledge,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Resource {
    name: String,
    kind: ResourceKind,
    content: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    source_dir: Option<PathBuf>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Role {
    name: String,
    description: String,
    instructions: String,
    model: Id,
    #[serde(default)]
    harness: Id,
    resources: Vec<Id>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct Member {
    model: Option<Id>,
    harness: Option<Id>,
    resources: Option<Vec<Id>>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Project {
    name: String,
    members: BTreeMap<Id, Member>,
    #[serde(default)]
    directory: Option<PathBuf>,
    #[serde(default)]
    default_model: Option<Id>,
    #[serde(default)]
    default_resources: Option<Vec<Id>>,
    #[serde(default)]
    jobs: BTreeMap<Id, project_tasks::ProjectTask>,
}

#[derive(Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Visibility {
    #[default]
    Coordinator,
    Group,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum ChatMode {
    Coordinator,
}

#[derive(Clone, Serialize, Deserialize)]
struct Chat {
    name: String,
    project: Id,
    members: Vec<Id>,
    coordinator: Id,
    mode: ChatMode,
    visibility: Visibility,
    #[serde(default)]
    nicknames: BTreeMap<Id, String>,
    #[serde(default)]
    overrides: BTreeMap<Id, Member>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Binding {
    role: Role,
    model: Model,
    harness: Harness,
    resources: Vec<Resource>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    project_directory: Option<PathBuf>,
}

impl Config {
    fn model_harness<'a>(&'a self, model: &'a Model) -> Result<Option<&'a Harness>> {
        match &model.harness_id {
            Some(id) => self
                .harnesses
                .get(id)
                .map(Some)
                .ok_or_else(|| "模型绑定的 Harness 不存在".into()),
            None => Ok(model.harness.as_ref()),
        }
    }

    fn binding(&self, role_id: &str, member: &Member) -> Result<Binding> {
        let role = self.roles.get(role_id).ok_or("角色不存在")?;
        let model = self
            .models
            .get(member.model.as_ref().unwrap_or(&role.model))
            .ok_or("模型不存在")?;
        let (model, harness) = self.runtime_model(model, member.harness.as_deref().unwrap_or(&role.harness))?;
        let resources = member
            .resources
            .as_ref()
            .unwrap_or(&role.resources)
            .iter()
            .map(|id| {
                self.resources
                    .get(id)
                    .cloned()
                    .ok_or_else(|| "资源不存在".to_owned())
            })
            .collect::<Result<_>>()?;
        Ok(Binding {
            role: role.clone(),
            model,
            harness,
            resources,
            project_directory: None,
        })
    }

    fn runtime_model(&self, model: &Model, selection: &str) -> Result<(Model, Harness)> {
        let (engine, harness) = match selection {
            "runtime:dsh" => (Engine::Dsh, None),
            "runtime:pi" => (Engine::Pi, None),
            "runtime:claude_code" => (Engine::ClaudeCode, None),
            _ if selection.starts_with("profile:") => (
                Engine::Dsh,
                Some(self.harnesses.get(&selection["profile:".len()..])
                    .ok_or("所选 Harness 配置不存在，请先更换绑定")?),
            ),
            // Older workspaces stored the runtime on the model, with a role profile as fallback.
            _ => (model.engine, self.model_harness(model)?.or_else(|| self.harnesses.get(selection))),
        };
        let mut model = model.clone();
        model.engine = engine;
        model.harness_id = None;
        model.harness = None;
        if engine == Engine::ClaudeCode {
            claude_runtime::validate(&model)?;
        }
        Ok((model, harness.cloned().unwrap_or_default()))
    }

    fn project_binding(&self, project: &Project, chat: Option<&Chat>, id: &str) -> Result<Binding> {
        let member = project.members.get(id).ok_or("角色不在项目中")?;
        let runtime = chat.and_then(|chat| chat.overrides.get(id));
        let effective = Member {
            model: runtime.and_then(|value| value.model.clone()).or_else(|| member.model.clone()).or_else(|| project.default_model.clone()),
            harness: runtime.and_then(|value| value.harness.clone()).or_else(|| member.harness.clone()),
            resources: runtime.and_then(|value| value.resources.clone()).or_else(|| member.resources.clone()).or_else(|| project.default_resources.clone()),
        };
        let mut binding = self.binding(id, &effective)?;
        binding.project_directory = project.directory.clone();
        if let Some(name) = chat.and_then(|chat| chat.nicknames.get(id)) {
            binding.role.name = name.clone();
        }
        Ok(binding)
    }

    fn validate(&self) -> Result<()> {
        for (id, role) in &self.roles {
            if role.name.trim().is_empty() || role.description.trim().is_empty() {
                return Err("请填写角色名称和调度描述".into());
            }
            self.binding(id, &Member::default())?;
        }
        for harness in self.harnesses.values() {
            harness.validate()?;
        }
        for model in self.models.values() {
            compatible::validate(model)?;
            if model.provider.trim().is_empty() || model.model.trim().is_empty() {
                return Err("请填写供应商和模型 ID".into());
            }
            if let Some(harness) = self.model_harness(model)? {
                harness.validate()?;
            }
        }
        for resource in self.resources.values() {
            if matches!(resource.kind, ResourceKind::Mcp) {
                harness::mcp_config(resource)?;
            }
        }
        for project in self.projects.values() {
            if project.directory.as_ref().is_some_and(|path| !path.is_absolute()) {
                return Err("项目工作目录须使用绝对路径".into());
            }
            if project.default_model.as_ref().is_some_and(|id| !self.models.contains_key(id))
                || project.default_resources.as_ref().is_some_and(|ids| ids.iter().any(|id| !self.resources.contains_key(id)))
            {
                return Err("项目默认使用的模型或资源不存在".into());
            }
            for id in project.members.keys() {
                self.project_binding(project, None, id)?;
            }
        }
        for chat in self.chats.values() {
            let project = self.projects.get(&chat.project).ok_or("项目不存在")?;
            let unique = chat.members.iter().collect::<BTreeSet<_>>();
            if unique.len() != chat.members.len()
                || !unique.contains(&chat.coordinator)
                || !chat
                    .members
                    .iter()
                    .all(|id| project.members.contains_key(id))
            {
                return Err("请选择本项目的群成员，并从中选择主控".into());
            }
            if chat.nicknames.keys().chain(chat.overrides.keys()).any(|member| !unique.contains(member)) {
                return Err("群聊成员配置只能用于群内角色".into());
            }
            let mut names = BTreeSet::new();
            for member in &chat.members {
                let name = chat.nicknames.get(member).unwrap_or(&self.roles[member].name);
                if name.trim().is_empty() || !names.insert(name.trim()) {
                    return Err("请为群成员设置不同的名称或群昵称".into());
                }
                self.project_binding(project, Some(chat), member)?;
            }
        }
        project_tasks::validate(self)?;
        Ok(())
    }
}

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Status {
    Running,
    Completed,
    Failed,
    Stopped,
}

#[derive(Clone, Serialize, Deserialize)]
struct RunMetrics {
    model: String,
    elapsed_ms: u64,
    tokens: Option<TokenUsage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    execution: Option<execution::Details>,
}

#[derive(Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq, Debug)]
struct TokenUsage {
    input: u64,
    output: u64,
}

#[derive(Clone, Serialize, Deserialize)]
struct Task {
    id: Id,
    #[serde(default)]
    batch: usize,
    role: Id,
    instruction: String,
    excerpts: Vec<String>,
    visibility: Visibility,
    status: Status,
    result: Option<String>,
    #[serde(default)]
    metrics: Option<RunMetrics>,
    #[serde(default = "default_use_tools")]
    use_tools: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    node_id: Option<String>,
}

fn default_use_tools() -> bool {
    true
}

#[derive(Clone, Serialize, Deserialize)]
struct HostMessage {
    batch: usize,
    text: String,
    metrics: RunMetrics,
    #[serde(default)]
    verified_public: bool,
}

#[derive(Clone, Serialize, Deserialize)]
struct Turn {
    id: Id,
    chat: Id,
    input: String,
    status: Status,
    tasks: Vec<Task>,
    result: Option<String>,
    bindings: BTreeMap<Id, Binding>,
    #[serde(default)]
    plan_metrics: Option<RunMetrics>,
    #[serde(default)]
    summary_metrics: Option<RunMetrics>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    coordinator_state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    original_coordinator: Option<Id>,
    #[serde(default)]
    text_only: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    direct_role: Option<Id>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    supplements: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    topology: Vec<topology::Node>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    topology_log: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    schedule_phase: Option<schedule::Phase>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    plan_runs: BTreeMap<usize, RunMetrics>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    host_messages: Vec<HostMessage>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct Data {
    config: Config,
    turns: Vec<Turn>,
    #[serde(skip)]
    installing_update: bool,
}

struct Store {
    path: PathBuf,
    data: Mutex<Data>,
    stops: Mutex<BTreeMap<Id, tokio::sync::oneshot::Sender<()>>>,
    events: Option<tauri::AppHandle>,
}

impl Store {
    fn load(path: PathBuf) -> Result<Self> {
        let mut data: Data = match fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(error)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Data::default(),
            Err(e) => return Err(error(e)),
        };
        let mut interrupted = false;
        for turn in &mut data.turns {
            if turn.status == Status::Running {
                interrupted = true;
                turn.status = Status::Failed;
                turn.schedule_phase = None;
                turn.result = Some("应用退出，运行已中断".into());
                for task in &mut turn.tasks {
                    if task.status == Status::Running {
                        task.status = Status::Failed;
                        task.result = Some("应用退出，运行已中断".into());
                    }
                }
            }
        }
        let store = Self {
            path,
            data: Mutex::new(data),
            stops: Mutex::default(),
            events: None,
        };
        if interrupted {
            store.update(|_| Ok(()))?;
        }
        Ok(store)
    }

    fn update<T>(&self, change: impl FnOnce(&mut Data) -> Result<T>) -> Result<T> {
        let mut data = self.data.lock().map_err(error)?;
        let mut next = data.clone();
        let value = change(&mut next)?;
        let dir = self.path.parent().ok_or("本地数据路径无效")?;
        fs::create_dir_all(dir).map_err(error)?;
        let mut file = tempfile::NamedTempFile::new_in(dir).map_err(error)?;
        serde_json::to_writer(file.as_file_mut(), &next).map_err(error)?;
        file.flush().map_err(error)?;
        file.as_file().sync_all().map_err(error)?;
        file.persist(&self.path).map_err(error)?;
        *data = next;
        Ok(value)
    }

    fn turn(&self, id: &str, change: impl FnOnce(&mut Turn)) -> Result<()> {
        let chat = self.update(|data| {
            let turn = data
                .turns
                .iter_mut()
                .find(|turn| turn.id == id)
                .ok_or("任务不存在")?;
            change(turn);
            Ok(turn.chat.clone())
        })?;
        self.notify_chat(&chat);
        Ok(())
    }

    fn notify_chat(&self, chat: &str) {
        if let Some(app) = &self.events {
            use tauri::Emitter;
            let _ = app.emit("chat-progress", chat);
        }
    }
}

#[tauri::command]
fn snapshot(store: tauri::State<'_, Store>) -> Result<Data> {
    let mut data = store.data.lock().map_err(error)?.clone();
    for turn in &mut data.turns {
        turn.coordinator_state.clear();
    }
    Ok(data)
}

#[tauri::command]
fn save_config(
    store: tauri::State<'_, Store>,
    mut config: Config,
    minimax_credential: Option<credentials::MiniMaxCredential>,
    compatible_credential: Option<credentials::CompatibleCredential>,
) -> Result<()> {
    config.validate()?;
    store.update(|data| {
        let linked_harnesses = config.roles.values().map(|role| &role.harness)
            .chain(config.projects.values().flat_map(|project| project.members.values().filter_map(|member| member.harness.as_ref())))
            .chain(config.chats.values().flat_map(|chat| chat.overrides.values().filter_map(|member| member.harness.as_ref())));
        for harness in linked_harnesses {
            if data.config.harnesses.contains_key(harness) && !config.harnesses.contains_key(harness) {
                return Err("此 Harness 仍被角色或成员配置使用，请先解除绑定".into());
            }
        }
        project_tasks::preserve_runs(&data.config, &mut config);
        if let Some(credential) = minimax_credential {
            credentials::save_minimax(credential)?;
        }
        if let Some(credential) = compatible_credential {
            credentials::save_compatible(credential)?;
        }
        data.config = config;
        Ok(())
    })
}

#[tauri::command]
async fn test_model(
    store: tauri::State<'_, Store>,
    model: Model,
    test_token: Option<String>,
    harness_choice: Option<String>,
) -> Result<serde_json::Value> {
    let (mut model, harness) = store.data.lock().map_err(error)?.config
        .runtime_model(&model, harness_choice.as_deref().unwrap_or_default())?;
    if model.engine == Engine::Dsh {
        model.harness = Some(harness);
    }
    probe_model(model, test_token).await
}

async fn probe_model(model: Model, test_token: Option<String>) -> Result<serde_json::Value> {
    let mut config = Config::default();
    config.models.insert("test".into(), model.clone());
    config.validate()?;
    if model.engine == Engine::ClaudeCode {
        claude_runtime::validate(&model)?;
    }
    let token = test_token
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    if token.is_some() && !credentials::is_minimax(&model.provider) && model.endpoint.is_none() {
        return Err("此模型不支持临时 API Key".into());
    }
    let binding = Binding {
        role: Role {
            name: "连接测试".into(),
            description: "验证模型能返回文本".into(),
            instructions: "不要使用工具。请只回复 OK。".into(),
            model: "test".into(),
            harness: String::new(),
            resources: vec![],
        },
        harness: model.harness.clone().unwrap_or_default(),
        model,
        resources: vec![],
        project_directory: None,
    };
    let (result, metrics) = harness::answer_with_token(
        &binding,
        serde_json::json!({"operation":"worker","use_tools":false,"message":"请只回复 OK。"}),
        token,
        std::time::Duration::from_secs(45),
    )
    .await;
    Ok(match result {
        Ok(reply) => {
            serde_json::json!({ "ok": true, "reply": reply.chars().take(120).collect::<String>(), "metrics": metrics })
        }
        Err(message) => {
            serde_json::json!({ "ok": false, "message": message, "metrics": metrics })
        }
    })
}

#[tauri::command]
fn share_output(
    store: tauri::State<'_, Store>,
    turn_id: Id,
    task_id: Id,
    visibility: Visibility,
) -> Result<()> {
    store.update(|data| {
        let turn = data
            .turns
            .iter_mut()
            .find(|turn| turn.id == turn_id)
            .ok_or("运行不存在")?;
        let task = turn
            .tasks
            .iter_mut()
            .find(|task| task.id == task_id)
            .ok_or("任务不存在")?;
        if task.status != Status::Completed {
            return Err("任务完成后才能调整输出可见性".into());
        }
        task.visibility = visibility;
        Ok(())
    })
}

#[tauri::command]
fn stop_turn(store: tauri::State<'_, Store>, turn_id: Id) -> Result<()> {
    if let Some(stop) = store.stops.lock().map_err(error)?.remove(&turn_id) {
        let _ = stop.send(());
    }
    Ok(())
}

fn start_turn(app: tauri::AppHandle, store: &Store, chat: Chat, turn: Turn) -> Result<Id> {
    let id = turn.id.clone();
    let (stop, stopped) = tokio::sync::oneshot::channel();
    store.stops.lock().map_err(error)?.insert(id.clone(), stop);
    store.notify_chat(&turn.chat);
    tauri::async_runtime::spawn(schedule::run(app, chat, turn, stopped));
    Ok(id)
}

#[tauri::command]
fn resume_turn(
    app: tauri::AppHandle,
    store: tauri::State<'_, Store>,
    turn_id: Id,
    text_only: Option<bool>,
    supplement: Option<String>,
) -> Result<Id> {
    let (chat, turn) = store.update(|data| {
        if data.installing_update { return Err("正在安装更新，请等待应用重启".into()); }
        let index = data
            .turns
            .iter()
            .position(|turn| turn.id == turn_id)
            .ok_or("运行不存在")?;
        let turn = &data.turns[index];
        if turn.direct_role.is_some()
            || !(matches!(turn.status, Status::Failed | Status::Stopped)
                || turn.schedule_phase == Some(schedule::Phase::Blocked))
            || (turn.topology.is_empty() && !turn.tasks.iter().any(|task| task.status == Status::Completed))
            || data.turns[index + 1..]
                .iter()
                .any(|later| later.chat == turn.chat)
        {
            return Err("只能继续本群最近一次已有计划或结果的中断运行".into());
        }
        let chat = data
            .config
            .chats
            .get(&turn.chat)
            .ok_or("群聊不存在")?
            .clone();
        if !turn.bindings.contains_key(&chat.coordinator)
            || turn
                .original_coordinator
                .as_ref()
                .is_some_and(|id| *id != chat.coordinator)
        {
            return Err("继续调度需要使用开局时的主控".into());
        }
        let turn = &mut data.turns[index];
        turn.original_coordinator = Some(chat.coordinator.clone());
        turn.text_only = text_only.unwrap_or(turn.text_only);
        if let Some(text) = supplement.filter(|text| !text.trim().is_empty()) {
            turn.supplements.push(text);
        }
        turn.status = Status::Running;
        turn.schedule_phase = Some(schedule::Phase::Dispatching);
        turn.result = None;
        Ok((chat, turn.clone()))
    })?;
    start_turn(app, &store, chat, turn)
}

#[tauri::command]
fn submit(
    app: tauri::AppHandle,
    store: tauri::State<'_, Store>,
    chat_id: Id,
    input: String,
    text_only: Option<bool>,
    direct_role: Option<Id>,
) -> Result<Id> {
    let (chat, turn) = store.update(|data| prepare_turn(data, chat_id, input, text_only.unwrap_or_default(), direct_role))?;
    start_turn(app, &store, chat, turn)
}

fn prepare_turn(
    data: &mut Data,
    chat_id: Id,
    input: String,
    text_only: bool,
    direct_role: Option<Id>,
) -> Result<(Chat, Turn)> {
        if data.installing_update { return Err("正在安装更新，请等待应用重启".into()); }
    if input.trim().is_empty() {
        return Err("请输入任务原文".into());
    }
        if data
            .turns
            .iter()
            .any(|turn| turn.chat == chat_id && turn.status == Status::Running)
        {
            return Err("此群正在处理一轮任务".into());
        }
        let chat = data.config.chats.get(&chat_id).ok_or("群聊不存在")?.clone();
        if direct_role.as_ref().is_some_and(|role| !chat.members.contains(role)) {
            return Err("点名角色必须是当前群成员".into());
        }
        let project = data
            .config
            .projects
            .get(&chat.project)
            .ok_or("项目不存在")?;
        let bindings = chat
            .members
            .iter()
            .map(|id| Ok((id.clone(), data.config.project_binding(project, Some(&chat), id)?)))
            .collect::<Result<_>>()?;
        let tasks = direct_role.iter().map(|role| Task {
            id: id(),
            batch: 1,
            role: role.clone(),
            instruction: input.clone(),
            excerpts: vec![],
            visibility: chat.visibility,
            status: Status::Running,
            result: None,
            metrics: None,
            use_tools: !text_only,
            node_id: None,
        }).collect();
        let turn = Turn {
            id: id(),
            chat: chat_id,
            input,
            status: Status::Running,
            tasks,
            result: None,
            bindings,
            plan_metrics: None,
            summary_metrics: None,
            coordinator_state: String::new(),
            original_coordinator: Some(chat.coordinator.clone()),
            text_only,
            schedule_phase: direct_role.is_none().then_some(schedule::Phase::Planning),
            direct_role,
            supplements: vec![],
            topology: vec![],
            topology_log: vec![],
            plan_runs: BTreeMap::new(),
            host_messages: Vec::new(),
        };
        data.turns.push(turn.clone());
        Ok((chat, turn))
}

fn main() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(updates::InstallInProgress::default())
        .setup(|app| {
            let path = app.path().app_data_dir()?.join("workspace.json");
            let mut store = Store::load(path).map_err(std::io::Error::other)?;
            store.events = Some(app.handle().clone());
            app.manage(store);
            let handle = app.handle().clone();
            tauri::async_runtime::spawn(project_tasks::run_clock(handle));
            #[cfg(target_os = "macos")]
            updates::install_menu(app)?;
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            snapshot,
            save_config,
            test_model,
            submit,
            share_output,
            stop_turn,
            resume_turn,
            project_tasks::run_project_task,
            execution::open_artifact,
            execution::clear_chat,
            local_resources::discover_resources,
            local_resources::parse_local_resource,
            local_resources::pick_local_resource,
            marketplace::market_export,
            marketplace::market_preview,
            marketplace::market_import,
            marketplace::market_export_talents,
            marketplace::market_preview_talents,
            marketplace::market_import_talents,
            marketplace::team_market_request,
            updates::check_update,
            updates::install_update,
            updates::open_releases,
            model_catalog::codex_catalog,
            compatible::compatible_catalog,
            pi_runtime::pi_catalog,
            model_catalog::authorize_dsh_codex
        ])
        .run(tauri::generate_context!())
        .expect("无法启动 Agent 群聊");
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    #[ignore = "sends short requests using the configured local model accounts"]
    fn probes_saved_model_connections() {
        let workspace =
            std::env::var_os("AGENT_CHAT_VERIFY_WORKSPACE").expect("Set a workspace path");
        let requested =
            std::env::var("AGENT_CHAT_VERIFY_MODELS").expect("Set comma-separated model IDs");
        let data: Data = serde_json::from_slice(&fs::read(workspace).unwrap()).unwrap();
        let models: Vec<Model> = requested
            .split(',')
            .map(|model_id| {
                let mut model = data.config
                    .models
                    .values()
                    .find(|model| model.model == model_id)
                    .unwrap()
                    .clone();
                model.harness = data.config.model_harness(&model).unwrap().cloned();
                model.harness_id = None;
                model
            })
            .collect();
        let (results, runtime_failures) = tauri::async_runtime::block_on(async {
            let mut workers = tokio::task::JoinSet::new();
            for model in models {
                workers.spawn(async move {
                    let id = model.model.clone();
                    (id, probe_model(model, None).await)
                });
            }
            let mut results = Vec::new();
            let mut runtime_failures = 0;
            while let Some(task) = workers.join_next().await {
                match task {
                    Ok(result) => results.push(result),
                    Err(_) => runtime_failures += 1,
                }
            }
            (results, runtime_failures)
        });
        let mut failures = runtime_failures;
        for (model, result) in results {
            match result {
                Ok(value) if value["ok"] == true => {
                    println!("{model}: OK ({} ms)", value["metrics"]["elapsed_ms"]);
                }
                Ok(value) => {
                    failures += 1;
                    println!("{model}: {}", value["message"]);
                }
                Err(message) => {
                    failures += 1;
                    println!("{model}: {message}");
                }
            }
        }
        assert_eq!(failures, 0, "One or more model routes failed");
    }

    #[test]
    fn model_runtime_takes_precedence_and_preserves_legacy_fallback() {
        let mut config: Config = serde_json::from_value(json!({
            "harnesses": { "old": { "name": "旧配置", "program": "dsh", "args": [], "profile": "legacy" } },
            "models": { "local": { "name": "本地模型", "provider": "provider", "model": "model", "subscription": false } },
            "roles": { "worker": { "name": "角色", "description": "测试", "instructions": "", "model": "local", "harness": "old", "resources": [] } },
            "resources": {}, "projects": {}, "chats": {}
        })).unwrap();
        let member = Member::default();
        assert_eq!(
            config.binding("worker", &member).unwrap().harness.profile,
            "legacy"
        );
        config.models.get_mut("local").unwrap().harness = Some(Harness::default());
        assert_eq!(
            config.binding("worker", &member).unwrap().harness.profile,
            "headless"
        );
        config.harnesses.insert(
            "saved".into(),
            Harness { profile: "role-tools".into(), ..Harness::default() },
        );
        config.models.get_mut("local").unwrap().harness_id = Some("saved".into());
        assert_eq!(
            config.binding("worker", &member).unwrap().harness.profile,
            "role-tools"
        );
        config.harnesses.remove("saved");
        assert!(config.binding("worker", &member).is_err());
        config.models.get_mut("local").unwrap().harness_id = None;
        config.models.get_mut("local").unwrap().harness = None;
        config.harnesses.clear();
        assert_eq!(
            config.binding("worker", &member).unwrap().harness.profile,
            "headless"
        );
    }

    #[test]
    fn roles_and_members_choose_runtime_independently_of_the_model() {
        let config: Config = serde_json::from_value(json!({
            "harnesses": { "local": { "name": "本机 DSH", "program": "", "args": [], "profile": "local" } },
            "models": {
                "shared": { "name": "共享模型", "provider": "anthropic", "model": "sonnet", "subscription": false, "engine": "claude_code" },
                "other": { "name": "其他模型", "provider": "deepseek-official", "model": "deepseek-v4-pro", "subscription": false }
            },
            "roles": {
                "worker": { "name": "角色", "description": "测试", "instructions": "", "model": "shared", "harness": "runtime:pi", "resources": [] },
                "host": { "name": "主控", "description": "测试", "instructions": "", "model": "shared", "harness": "runtime:claude_code", "resources": [] }
            },
            "resources": {},
            "projects": { "test": { "name": "项目", "members": { "host": {}, "worker": { "harness": "profile:local" } } } },
            "chats": {}
        })).unwrap();
        config.validate().unwrap();
        let worker = config.binding("worker", &Member::default()).unwrap();
        let host = config.binding("host", &Member::default()).unwrap();
        assert_eq!(worker.model.model, host.model.model);
        assert!(worker.model.engine == Engine::Pi);
        assert!(host.model.engine == Engine::ClaudeCode);

        let project = &config.projects["test"];
        let member = config.project_binding(project, None, "worker").unwrap();
        assert!(member.model.engine == Engine::Dsh);
        assert_eq!(member.harness.profile, "local");
        let mut chat: Chat = serde_json::from_value(json!({
            "project": "test", "name": "群聊", "members": ["host", "worker"], "coordinator": "host",
            "mode": "coordinator", "visibility": "group",
            "overrides": { "worker": { "model": "other" } }
        })).unwrap();
        let member = config.project_binding(project, Some(&chat), "worker").unwrap();
        assert_eq!(member.model.model, "deepseek-v4-pro");
        assert_eq!(member.harness.profile, "local");
        chat.overrides.get_mut("worker").unwrap().harness = Some("runtime:pi".into());
        let member = config.project_binding(project, Some(&chat), "worker").unwrap();
        assert_eq!(member.model.model, "deepseek-v4-pro");
        assert!(member.model.engine == Engine::Pi);
        assert!(config.runtime_model(&config.models["other"], "runtime:claude_code").is_err());
        assert!(config.runtime_model(&config.models["other"], "profile:missing").is_err());
    }
}
