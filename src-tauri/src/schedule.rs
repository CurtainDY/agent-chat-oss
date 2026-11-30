use crate::{
    default_use_tools, error, harness, id, topology, Binding, Chat, Data, HostMessage, Id, Result, RunMetrics,
    Status, Store, Task, TokenUsage, Turn, Visibility,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{collections::{BTreeMap, BTreeSet}, future::Future};
use tauri::Manager;

const MAX_BATCHES_PER_RUN: usize = 64;
const RUN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30 * 60);

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Phase {
    Planning,
    Dispatching,
    Executing,
    Summarizing,
    Blocked,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct InitialPlan {
    topology: Vec<topology::Node>,
    #[serde(default)]
    state: String,
}

#[derive(Deserialize)]
struct Plan {
    decision: Option<Decision>,
    #[serde(default)]
    state: String,
    #[serde(default)]
    public_event: Option<PublicEvent>,
    tasks: Vec<Dispatch>,
    #[serde(default)]
    topology: Option<Vec<topology::Node>>,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum PublicEvent {
    Daybreak {
        eliminated: Vec<u16>,
        order: Vec<u16>,
        direction: SpeakingDirection,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum SpeakingDirection {
    Clockwise,
    Counterclockwise,
}

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Decision {
    Dispatch,
    Complete,
    Blocked,
}

#[derive(Deserialize)]
struct Dispatch {
    role: String,
    instruction: String,
    #[serde(default)]
    excerpts: Vec<String>,
    visibility: Option<Visibility>,
    #[serde(default = "default_use_tools")]
    use_tools: bool,
    #[serde(default)]
    node: Option<String>,
}

fn parse_plan(text: &str) -> Result<Plan> {
    serde_json::from_str(json_reply(text)).map_err(|e| format!("主控派发方案无效：{e}"))
}

fn json_reply(text: &str) -> &str {
    let text = text.trim();
    text
        .strip_prefix("```json")
        .and_then(|body| body.strip_suffix("```"))
        .unwrap_or(text)
        .trim()
}

fn validate_plan(plan: Plan, chat: &Chat, turn: &Turn) -> Result<Vec<Task>> {
    if plan.tasks.len() > 8 {
        return Err("每批最多派发 8 项任务。人数超过 8 时分批收集，把尚未派发的名单记入 state，收齐后再结算。".into());
    }
    plan.tasks
        .into_iter()
        .map(|item| {
            let role = resolve_planned_role(&item.role, chat, turn)?;
            if item.instruction.trim().is_empty() {
                return Err("派发指令不能为空".into());
            }
            if item
                .excerpts
                .iter()
                .any(|text| {
                    text.trim().is_empty() ||
                    !(turn.input.contains(text) || turn.supplements.iter().any(|note| note.contains(text)))
                })
            {
                return Err("任务引用必须是本轮用户输入的原文片段".into());
            }
            Ok(Task {
                id: id(),
                batch: 0,
                role,
                instruction: item.instruction,
                excerpts: item.excerpts,
                visibility: item.visibility.unwrap_or(chat.visibility),
                status: Status::Running,
                result: None,
                metrics: None,
                use_tools: !turn.text_only && item.use_tools,
                node_id: item.node,
            })
        })
        .collect()
}

fn resolve_planned_role(target: &str, chat: &Chat, turn: &Turn) -> Result<Id> {
    if target.trim() == "host" || target.trim() == chat.coordinator {
        return Ok(chat.coordinator.clone());
    }
    resolve_worker(target, chat, turn)
}

fn seat_prefix(value: &str) -> Option<(u16, &str)> {
    let value = value.trim();
    let digits = value.bytes().take_while(u8::is_ascii_digit).count();
    let number = value[..digits].parse::<u16>().ok()?;
    (number > 0).then(|| (number, value[digits..].trim_start()))
}

fn named_seat(name: &str) -> Option<u16> {
    let (number, suffix) = seat_prefix(name)?;
    suffix.starts_with('号').then_some(number)
}

fn worker_refs<'a>(
    chat: &'a Chat,
    turn: &'a Turn,
) -> impl Iterator<Item = (String, &'a Id, &'a Binding)> {
    turn.bindings
        .iter()
        .filter(|(id, _)| **id != chat.coordinator)
        .enumerate()
        .map(|(index, (id, binding))| (format!("m{:02}", index + 1), id, binding))
}

fn resolve_worker(target: &str, chat: &Chat, turn: &Turn) -> Result<Id> {
    let target = target.trim();
    let role = if let Some((id, _)) = turn.bindings.get_key_value(target) {
        Some(id)
    } else if let Some((_, id, _)) =
        worker_refs(chat, turn).find(|(reference, _, _)| reference == target)
    {
        Some(id)
    } else {
        let mut names = turn
            .bindings
            .iter()
            .filter(|(_, binding)| binding.role.name == target);
        match (names.next(), names.next()) {
            (Some((id, _)), None) => Some(id),
            (None, _) => seat_prefix(target)
                .filter(|(_, suffix)| matches!(*suffix, "" | "号" | "号玩家" | "号 玩家"))
                .and_then(|(seat, _)| {
                    let mut matches = turn
                        .bindings
                        .iter()
                        .filter(|(_, binding)| named_seat(&binding.role.name) == Some(seat));
                    match (matches.next(), matches.next()) {
                        (Some((id, _)), None) => Some(id),
                        _ => None,
                    }
                }),
            _ => None,
        }
    };
    role.filter(|id| **id != chat.coordinator)
        .cloned()
        .ok_or_else(|| "派发对象必须是本群的一位工作角色。请从 members 逐字抄用 ref（例如 m01），不要生成 UUID。主控自己的结算和规则判断应写入 state，直接推进到下一项玩家任务。".into())
}

fn next_batch(
    mut plan: Plan,
    chat: &Chat,
    turn: &Turn,
) -> Result<(Decision, String, Option<String>, Vec<Task>)> {
    let decision = plan.decision.unwrap_or(if plan.tasks.is_empty() {
        Decision::Complete
    } else {
        Decision::Dispatch
    });
    if decision == Decision::Dispatch && plan.tasks.is_empty() {
        return Err("主控要求继续派发，但未提供任务".into());
    }
    if decision != Decision::Dispatch && !plan.tasks.is_empty() {
        return Err("主控结束调度时仍包含未派发的任务".into());
    }
    let state = plan.state.chars().take(24_000).collect();
    let event = plan.public_event.take();
    let tasks = validate_plan(plan, chat, turn)?;
    let announcement = public_notice(event, &tasks, chat, turn)?;
    Ok((decision, state, announcement, tasks))
}

fn public_notice(event: Option<PublicEvent>, tasks: &[Task], chat: &Chat, turn: &Turn) -> Result<Option<String>> {
    let mut recipients = Vec::new();
    for task in tasks.iter().filter(|task| task.visibility == Visibility::Group) {
        let name = turn.bindings[&task.role].role.name.as_str();
        if !recipients.contains(&name) {
            recipients.push(name);
        }
    }
    if recipients.is_empty() {
        return Ok(None);
    }
    let dispatch = format!("请 {} 完成公开任务。", recipients.join("、"));
    if tasks.iter().any(|task| task.visibility != Visibility::Group) {
        return Ok(Some(dispatch));
    }
    let Some(PublicEvent::Daybreak { eliminated, order, direction }) = event else {
        return Ok(Some(dispatch));
    };
    let seats: BTreeSet<_> = worker_refs(chat, turn)
        .filter_map(|(_, _, binding)| named_seat(&binding.role.name))
        .collect();
    let Some(first) = order.first() else {
        return Err("天亮公告需要发言顺序".into());
    };
    let mentioned: BTreeSet<_> = eliminated.iter().chain(&order).copied().collect();
    if mentioned.len() != eliminated.len() + order.len() || !mentioned.is_subset(&seats) ||
        !recipients.iter().any(|name| named_seat(name) == Some(*first))
    {
        return Err("天亮公告须使用本局座号，出局者不能发言，首位发言人须收到公开派发".into());
    }
    let seat_list = |numbers: &[u16]| numbers.iter().map(|seat| format!("{seat} 号")).collect::<Vec<_>>().join("、");
    let night = if eliminated.is_empty() {
        "昨夜是平安夜".to_owned()
    } else {
        format!("昨夜出局：{}", seat_list(&eliminated))
    };
    let direction = match direction {
        SpeakingDirection::Clockwise => "顺时针",
        SpeakingDirection::Counterclockwise => "逆时针",
    };
    Ok(Some(format!("天亮了。{night}。{direction}发言顺序：{}。请 {first} 号先发言。", seat_list(&order))))
}

pub(crate) async fn run(
    app: tauri::AppHandle,
    chat: Chat,
    turn: Turn,
    mut stop: tokio::sync::oneshot::Receiver<()>,
) {
    let store = app.state::<Store>();
    let access = crate::history::Access { app: app.clone(), chat: turn.chat.clone() };
    let (status, result) = tokio::select! {
        biased;
        _ = &mut stop => (Status::Stopped,
            if turn.direct_role.is_some() { "已停止回复。" } else { "已停止调度。" }.to_owned()),
        outcome = tokio::time::timeout(RUN_TIMEOUT, async {
            let invoke = move |binding: Binding, input| {
                let access = access.clone();
                async move { harness::answer(&binding, input, access).await }
            };
            if turn.direct_role.is_some() {
                answer_direct(&store, &turn, invoke).await
            } else {
                orchestrate(&store, &chat, &turn, invoke).await
            }
        }) => match outcome {
            Ok(Ok(value)) => (Status::Completed, value),
            Ok(Err(error)) => (Status::Failed, error),
            Err(_) => (Status::Stopped, "达到本次运行的 30 分钟上限，已保留已有结果。".to_owned()),
        },
    };
    if let Ok(mut stops) = store.stops.lock() {
        stops.remove(&turn.id);
    }
    let saved = store.turn(&turn.id, |current| {
        current.status = status;
        current.result = Some(result);
        if status != Status::Completed || current.schedule_phase != Some(Phase::Blocked) {
            current.schedule_phase = None;
        }
        for task in &mut current.tasks {
            if task.status == Status::Running {
                task.status = if status == Status::Stopped {
                    Status::Stopped
                } else {
                    Status::Failed
                };
                task.result = Some("本次任务已中断".into());
            }
        }
    });
    if let Err(e) = saved {
        eprintln!("无法保存任务结果：{e}");
    }
}

async fn answer_direct<Invoke, Reply>(store: &Store, turn: &Turn, invoke: Invoke) -> Result<String>
where
    Invoke: FnOnce(Binding, Value) -> Reply,
    Reply: Future<Output = (Result<String>, RunMetrics)>,
{
    let role = turn.direct_role.as_ref().ok_or("缺少点名角色")?;
    let binding = turn.bindings.get(role).ok_or("点名角色不存在")?.clone();
    let (history, shared) = {
        let data = store.data.lock().map_err(error)?;
        let mut history: Vec<_> = data.turns.iter().rev().filter(|prior| {
            prior.chat == turn.chat && prior.id != turn.id && prior.status == Status::Completed
                && prior.direct_role.as_ref() == Some(role)
        }).take(4).map(|prior| {
            json!({
                "user": prior.input.chars().take(4000).collect::<String>(),
                "reply": prior.result.as_deref().map(|text| text.chars().take(4000).collect::<String>()),
            })
        }).collect();
        history.reverse();
        let (_, mut shared) = previous_context(&data, turn);
        shared.drain(..shared.len().saturating_sub(24));
        (history, shared)
    };
    let (reply, metrics) = invoke(binding, json!({
        "operation": "worker",
        "instructions": "直接回复当前点名你的用户。近期对话是你与该用户的对话。",
        "assignment": turn.input,
        "recent_direct_conversation": history,
        "shared_outputs": shared,
        "use_tools": !turn.text_only,
    })).await;
    store.turn(&turn.id, |current| {
        if let Some(task) = current.tasks.first_mut() {
            task.status = if reply.is_ok() { Status::Completed } else { Status::Failed };
            task.result = Some(match &reply { Ok(text) | Err(text) => text.clone() });
            task.metrics = Some(metrics);
        }
    })?;
    reply
}

async fn orchestrate<Invoke, Reply>(
    store: &Store,
    chat: &Chat,
    turn: &Turn,
    invoke: Invoke,
) -> Result<String>
where
    Invoke: Fn(Binding, Value) -> Reply + Clone + Send + 'static,
    Reply: Future<Output = (Result<String>, RunMetrics)> + Send + 'static,
{
    let coordinator = &turn.bindings[&chat.coordinator];
    let members: Vec<_> = worker_refs(chat, turn)
        .map(|(reference, _, binding)| json!({ "ref": reference, "name": binding.role.name, "seat": named_seat(&binding.role.name), "description": binding.role.description }))
        .collect();
    let mut state = turn.coordinator_state.clone();
    let mut batch = turn.tasks.last().map_or(1, |task| task.batch + 1);
    let first_batch = batch;
    let resume_batch = (batch > 1 || !turn.topology.is_empty()).then_some(batch);
    let mut preceding_batch = None;
    let mut repeats = 0;
    if turn.topology.is_empty() {
        let context = turn_context(store, turn, chat)?;
        let mut request = json!({
            "operation": "plan", "phase": "initial",
            "instructions": "先制定覆盖整个目标的任务计划，这一步只生成计划，暂不派发。只返回 JSON 对象：{\"topology\":[{\"id\":\"唯一简短ID\",\"title\":\"任务标题\",\"role\":\"m01 或 host\",\"depends_on\":[]}],\"state\":\"主控私有工作记录\"}。把所有可预见的阶段、依赖、验证和交付纳入计划。依赖结果才知道的后续工作可先安排检查点，执行时再细化。没有可用工作角色时也要规划，主控任务用 host。给用户看的标题只写工作内容，禁止透露私有材料、身份、凭据或输出。",
            "input": turn.input, "supplements": turn.supplements, "members": members,
            "recent_conversation": context.history, "shared_outputs": context.shared,
            "recent_results": task_reports(&context.tasks, turn, chat),
            "coordinator_state": state
        });
        store.turn(&turn.id, |current| current.schedule_phase = Some(Phase::Planning))?;
        loop {
            let (reply, metrics) = invoke(coordinator.clone(), request.clone()).await;
            let checked = serde_json::from_str::<InitialPlan>(json_reply(&reply?))
                .map_err(|reason| format!("主控初始计划无效：{reason}"))
                .and_then(|plan| {
                    let nodes = topology::revise(&[], Some(plan.topology), &context.tasks,
                        |target| resolve_planned_role(target, chat, turn))?;
                    Ok((nodes, plan.state.chars().take(24_000).collect::<String>()))
                });
            match checked {
                Ok((nodes, initial_state)) => {
                    state = initial_state;
                    store.turn(&turn.id, |current| {
                        accumulate_metrics(&mut current.plan_metrics, metrics.clone());
                        current.plan_runs.insert(0, metrics);
                        current.coordinator_state = state.clone();
                        current.topology_log.push(format!("初始计划 · {} 个节点", nodes.len()));
                        current.topology = nodes;
                        current.schedule_phase = Some(Phase::Dispatching);
                    })?;
                    break;
                }
                Err(error) if request.get("validation_error").is_none() => {
                    request["validation_error"] = json!(error);
                    store.turn(&turn.id, |current| {
                        accumulate_metrics(&mut current.plan_metrics, metrics);
                    })?;
                }
                Err(error) => return Err(error),
            }
        }
    } else {
        store.turn(&turn.id, |current| current.schedule_phase = Some(Phase::Dispatching))?;
    }
    let finish_reason = loop {
        let context = turn_context(store, turn, chat)?;
        let mut request = json!({
            "operation": "plan", "phase": "dispatch",
            "instructions": "持续推进用户目标。你可以每批并行派发最多八项，也可以分批顺序派发。仅返回 JSON：{\"decision\":\"dispatch|complete|blocked\",\"state\":\"给下一批主控的工作记录\",\"tasks\":[{\"role\":\"成员 ID\",\"instruction\":\"任务说明与该角色有权知道的材料\",\"excerpts\":[],\"visibility\":null}]}。dispatch 至少一个任务。目标完成用 complete；需要用户提供信息或无法安全继续用 blocked。退出时 tasks 为空，state 说明结果或缺少的信息。state 保留目标、阶段、已确认事实、待办和必要的角色私有状态，后续主控依靠它继续。派发给一个角色时，只给它该角色应知道的材料，禁止转发其他角色的私有派发或私有输出。只在需要逐字传递原文连续片段时填写 excerpts；改写或归纳放进 instruction。如果有 validation_error，上一次方案整批未派发，请在同一阶段修正，不要跳过任务。visibility 可为 coordinator 或 group，未指定用 null。不要重复已成功且无须复核的工作。",
            "input": turn.input, "supplements": turn.supplements, "members": members, "default_visibility": chat.visibility,
            "batch_limit": "每批最多 8 项，收票等超过 8 人的阶段必须分批。state 保存尚未收齐的座号。未收齐不可公布票型或结算。role 逐字填写 members 中的 ref，例如 m01；不要生成 UUID。",
            "topology": {
                "instructions": "初始计划已保存。tasks 中必须使用 node 字段引用现有计划节点，role 与该节点的 m01 等短编号或 host 一致。只派发前置节点均已完成的工作。需要调整时返回完整 topology，可增删待派发节点、修改标题、执行人和依赖。已派发节点原样保留，status 由应用维护，修订时不要输出 status。完成前执行或移除剩余待办。遇到失败可修订下游依赖，新增重试或补救节点。标题不得写入私有材料。",
                "current": context.topology
            },
            "public_event": "应用根据公开收件人生成派发提示。狼人杀首批日间发言须单独派公开任务，并在 JSON 顶层填写 public_event，例如 {\"type\":\"daybreak\",\"eliminated\":[],\"order\":[5,6,7],\"direction\":\"clockwise\"}。eliminated 为空表示平安夜，order 是完整的存活发言顺序，首位须在本批收到公开派发。direction 可用 clockwise 或 counterclockwise。其他步骤省略 public_event。",
            "worker_tools": if turn.text_only {
                "本轮工作角色只进行文字回复。把他们需要的信息写进派发指令。"
            } else {
                "派发任务可选填布尔字段 use_tools。只需按提供的材料回复的发言、角色扮演、游戏行动和投票，一律设置 use_tools:false。只有需要实际调用资源或工具的任务才保留工具。"
            },
            "resume": (resume_batch == Some(batch)).then_some("按已有私有状态和任务记录恢复同一次运行。保留已经完成的行动；只有没有旧状态时才从现有任务重建，禁止给已发身份的玩家重新发牌。"),
            "recent_conversation": context.history, "shared_outputs": context.shared,
            "batch": batch, "coordinator_state": state, "recent_results": task_reports(&context.tasks, turn, chat),
        });
        let ((decision, next_state, announcement, mut tasks, nodes), metrics) = loop {
            let (reply, metrics) = invoke(coordinator.clone(), request.clone()).await;
            store.turn(&turn.id, |current| {
                accumulate_metrics(&mut current.plan_metrics, metrics.clone())
            })?;
            match parse_plan(&reply?).and_then(|mut plan| {
                let proposed = plan.topology.take();
                let nodes = topology::revise(&context.nodes, proposed, &context.tasks,
                    |target| resolve_planned_role(target, chat, turn))?;
                let (decision, state, announcement, tasks) = next_batch(plan, chat, turn)?;
                topology::validate_dispatch(&nodes, &context.tasks, &tasks)?;
                if decision == Decision::Complete {
                    topology::ensure_no_pending(&nodes, &context.tasks)?;
                }
                Ok((decision, state, announcement, tasks, nodes))
            }) {
                Ok(batch) => break (batch, metrics),
                Err(error) if request.get("validation_error").is_none() => {
                    request["validation_error"] = json!(error);
                }
                Err(error) => return Err(error),
            }
        };
        state = next_state;
        if decision != Decision::Dispatch {
            store.turn(&turn.id, |current| {
                current.coordinator_state = state.clone();
                save_topology_revision(current, nodes, batch);
                current.schedule_phase = Some(Phase::Summarizing);
            })?;
            break decision;
        }
        if batch - first_batch == MAX_BATCHES_PER_RUN {
            return Err("达到本次运行的 64 批上限，已保留已有结果。".into());
        }
        let mut signature: Vec<_> = tasks.iter().map(|task| {
            (task.role.clone(),
                task.instruction.split_whitespace().collect::<Vec<_>>().join(" "), task.excerpts.clone())
        }).collect();
        signature.sort();
        repeats = if preceding_batch.as_ref() == Some(&signature) { repeats + 1 } else { 1 };
        if repeats == 3 {
            return Err("主控连续第三次提出相同派发，已保留已有结果。".into());
        }
        preceding_batch = Some(signature);
        for task in &mut tasks {
            task.batch = batch;
        }
        let host_message = announcement.map(|text| HostMessage {
            batch,
            text,
            metrics: metrics.clone(),
            verified_public: true,
        });
        store.turn(&turn.id, |current| {
            current.coordinator_state = state.clone();
            save_topology_revision(current, nodes, batch);
            current.schedule_phase = Some(Phase::Executing);
            current.host_messages.extend(host_message);
            current.plan_runs.insert(batch, metrics);
            current.tasks.extend(tasks.clone());
        })?;

        let shared = turn_context(store, turn, chat)?.shared;
        dispatch_batch(store, turn, tasks, shared, invoke.clone()).await?;
        store.turn(&turn.id, |current| current.schedule_phase = Some(Phase::Dispatching))?;
        batch += 1;
    };

    let context = turn_context(store, turn, chat)?;
    let (summary, metrics) = invoke(coordinator.clone(), json!({
        "operation": "summarize",
        "instructions": "直接回答用户。结合已完成的工作与主控记录。如果 finish_reason 是 blocked，明确说明阻塞和需要的输入。只公开获准共享的信息和可公开的结论，禁止披露私有派发材料或私有原始输出。",
        "input": turn.input,
        "supplements": turn.supplements,
        "recent_conversation": context.history,
        "coordinator_state": state,
        "finish_reason": finish_reason,
        "reports": task_reports(&context.tasks, turn, chat)
    })).await;
    store.turn(&turn.id, |current| {
        current.summary_metrics = Some(metrics);
        if summary.is_ok() && finish_reason == Decision::Blocked {
            current.schedule_phase = Some(Phase::Blocked);
        }
    })?;
    summary
}

fn save_topology_revision(turn: &mut Turn, nodes: Vec<topology::Node>, batch: usize) {
    if turn.topology != nodes {
        turn.topology_log.push(topology::change_summary(&turn.topology, &nodes, batch));
        turn.topology = nodes;
    }
}

fn accumulate_metrics(total: &mut Option<RunMetrics>, mut latest: RunMetrics) {
    let Some(value) = total.as_mut() else {
        latest.execution = None;
        *total = Some(latest);
        return;
    };
    value.elapsed_ms = value.elapsed_ms.saturating_add(latest.elapsed_ms);
    value.tokens = value.tokens.zip(latest.tokens).and_then(|(a, b)| {
        Some(TokenUsage {
            input: a.input.checked_add(b.input)?,
            output: a.output.checked_add(b.output)?,
        })
    });
}

struct TurnContext {
    history: Vec<Value>,
    shared: Vec<Value>,
    tasks: Vec<Task>,
    nodes: Vec<topology::Node>,
    topology: Vec<Value>,
}

fn turn_context(store: &Store, turn: &Turn, chat: &Chat) -> Result<TurnContext> {
    let data = store.data.lock().map_err(error)?;
    let current = data
        .turns
        .iter()
        .find(|current| current.id == turn.id)
        .ok_or("运行不存在")?;
    let (history, mut shared) = previous_context(&data, current);
    shared.extend(public_materials(&current.tasks, &current.host_messages, current));
    shared.drain(..shared.len().saturating_sub(24));
    let roles: BTreeMap<_, _> = worker_refs(chat, current)
        .map(|(reference, id, _)| (id, reference)).collect();
    let tasks: BTreeMap<_, _> = current.tasks.iter()
        .filter_map(|task| task.node_id.as_ref().map(|id| (id, task.status))).collect();
    let topology = current.topology.iter().map(|node| {
        let role = if node.role == chat.coordinator { Some("host") } else { roles.get(&node.role).map(String::as_str) };
        json!({"id":node.id,"title":node.title,"role":role,"depends_on":node.depends_on,
            "status":tasks.get(&node.id).copied().map_or_else(|| json!("pending"), |status| json!(status))})
    }).collect();
    Ok(TurnContext { history, shared, tasks: current.tasks.clone(), nodes: current.topology.clone(), topology })
}

fn task_reports(tasks: &[Task], turn: &Turn, chat: &Chat) -> Vec<Value> {
    let references: BTreeMap<_, _> = worker_refs(chat, turn)
        .map(|(reference, id, _)| (id, reference))
        .collect();
    tasks[tasks.len().saturating_sub(32)..].iter().map(|task| {
        json!({
            "batch": task.batch,
            "role": turn.bindings[&task.role].role.name,
            "role_ref": references.get(&task.role),
            "assignment": task.instruction.chars().take(4000).collect::<String>(),
            "node": task.node_id,
            "status": task.status,
            "visibility": task.visibility,
            "output": task.result.as_deref().map(|value| value.chars().take(8000).collect::<String>())
        })
    }).collect()
}

fn public_materials(tasks: &[Task], announcements: &[HostMessage], turn: &Turn) -> Vec<Value> {
    let recent = tasks
        .iter()
        .filter(|task| task.visibility == Visibility::Group && task.status == Status::Completed)
        .filter_map(|task| {
            Some((
                task.batch,
                json!({
                    "role": turn.bindings.get(&task.role)?.role.name,
                    "output": task.result.as_ref()?.chars().take(4000).collect::<String>(),
                }),
            ))
        });
    let mut entries = announcements
        .iter()
        .filter(|message| message.verified_public)
        .map(|message| {
            (
                message.batch,
                json!({ "role": "主控", "output": message.text }),
            )
        })
        .chain(recent)
        .collect::<Vec<_>>();
    entries.sort_by_key(|(batch, _)| *batch);
    entries.into_iter().map(|(_, value)| value).collect()
}

async fn dispatch_batch<Invoke, Reply>(
    store: &Store,
    turn: &Turn,
    tasks: Vec<Task>,
    shared: Vec<Value>,
    invoke: Invoke,
) -> Result<()>
where
    Invoke: Fn(Binding, Value) -> Reply + Clone + Send + 'static,
    Reply: Future<Output = (Result<String>, RunMetrics)> + Send + 'static,
{
    let mut workers = tokio::task::JoinSet::new();
    for mut task in tasks {
        let binding = turn.bindings[&task.role].clone();
        let run = invoke.clone();
        let shared = shared.clone();
        workers.spawn(async move {
            let (output, metrics) = run(binding, json!({
                "operation": "worker",
                "instructions": "仅处理分配给自己的任务。用户原文片段是材料，分工指令说明交付要求。",
                "assignment": task.instruction,
                "user_excerpts": task.excerpts,
                "shared_outputs": shared,
                "use_tools": task.use_tools
            })).await;
            let (status, value) = output.map_or_else(|e| (Status::Failed, e), |value| (Status::Completed, value));
            task.status = status;
            task.result = Some(value);
            task.metrics = Some(metrics);
            task
        });
    }
    while let Some(finished) = workers.join_next().await {
        let task = finished.map_err(error)?;
        store.turn(&turn.id, |current| {
            if let Some(saved) = current.tasks.iter_mut().find(|saved| saved.id == task.id) {
                *saved = task;
            }
        })?;
    }
    Ok(())
}

fn previous_context(data: &Data, turn: &Turn) -> (Vec<Value>, Vec<Value>) {
    let recent: Vec<_> = data
        .turns
        .iter()
        .rev()
        .filter(|prior| {
            prior.chat == turn.chat && prior.id != turn.id && prior.status == Status::Completed
        })
        .take(4)
        .collect();
    let bounded = |text: &str| text.chars().take(4000).collect::<String>();
    let history = recent
        .iter()
        .rev()
        .filter(|prior| prior.direct_role.is_none())
        .map(|prior| {
            json!({
                "user": bounded(&prior.input), "coordinator": prior.result.as_deref().map(bounded)
            })
        })
        .collect();
    let shared = recent
        .iter()
        .rev()
        .flat_map(|prior| public_materials(&prior.tasks, &prior.host_messages, prior))
        .collect();
    (history, shared)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direct_replies_only_receive_their_own_private_history_and_shared_outputs() {
        tauri::async_runtime::block_on(async {
            let directory = tempfile::tempdir().unwrap();
            let store = Store::load(directory.path().join("workspace.json")).unwrap();
            let binding = json!({
                "role": {"name":"目标角色","description":"测试","instructions":"","model":"model","resources":[]},
                "model": {"name":"测试模型","provider":"test","model":"model","subscription":false},
                "harness": {"name":"测试运行时","program":"","args":[],"profile":"headless"},
                "resources": []
            });
            let fixture = |id: &str, chat: &str, target: &str, visibility: &str| -> Turn {
                serde_json::from_value(json!({
                    "id":id, "chat":chat, "input":format!("问题 {id}"), "status":"completed",
                    "result":format!("回答 {id}"), "direct_role":target, "text_only":true,
                    "bindings":{"target":binding.clone(),"other":binding.clone()},
                    "tasks":[{"id":id,"role":target,"instruction":format!("问题 {id}"),"excerpts":[],
                        "batch":1,"status":"completed","result":format!("回答 {id}"),"visibility":visibility}]
                })).unwrap()
            };
            let mut current = fixture("current", "chat", "target", "coordinator");
            current.status = Status::Running;
            current.result = None;
            current.tasks[0].status = Status::Running;
            store.update(|data| {
                data.turns.extend([
                    fixture("own", "chat", "target", "coordinator"),
                    fixture("private-other", "chat", "other", "coordinator"),
                    fixture("public-other", "chat", "other", "group"),
                    fixture("other-chat", "elsewhere", "target", "group"),
                    current.clone(),
                ]);
                Ok(())
            }).unwrap();
            let reply = answer_direct(&store, &current, |_, input| async move {
                assert_eq!(input["assignment"], "问题 current");
                assert_eq!(input["recent_direct_conversation"],
                    json!([{"user":"问题 own","reply":"回答 own"}]));
                assert_eq!(input["shared_outputs"], json!([{"role":"目标角色","output":"回答 public-other"}]));
                assert_eq!(input["use_tools"], false);
                (Ok("直接回复".into()), RunMetrics { model: "test".into(), elapsed_ms: 1, tokens: None, execution: None })
            }).await.unwrap();
            assert_eq!(reply, "直接回复");
            let data = store.data.lock().unwrap();
            let (coordinator_history, _) = previous_context(&data, &current);
            assert!(coordinator_history.is_empty());
            assert!(data.turns.last().unwrap().tasks[0].status == Status::Completed);
        });
    }

    #[test]
    fn runs_two_batches_before_completion_without_exposing_private_outputs() {
        run_two_batch_fixture(false);
    }

    #[test]
    fn revoking_sharing_during_planning_protects_both_current_and_previous_outputs() {
        run_two_batch_fixture(true);
    }

    fn run_two_batch_fixture(revoke: bool) {
        tauri::async_runtime::block_on(async {
            let dir = tempfile::tempdir().unwrap();
            let store = std::sync::Arc::new(Store::load(dir.path().join("workspace.json")).unwrap());
            let chat: Chat = serde_json::from_value(json!({
                "name": "群聊", "project": "project", "members": ["lead", "worker", "private_worker"],
                "coordinator": "lead", "mode": "coordinator", "visibility": "coordinator"
            }))
            .unwrap();
            let binding = json!({
                "role": { "name": "角色", "description": "test", "instructions": "", "model": "", "resources": [] },
                "model": { "name": "模型", "provider": "provider", "model": "model", "subscription": false },
                "harness": { "name": "harness", "program": "dsh", "args": [], "profile": "headless" },
                "resources": []
            });
            let mut lead_binding = binding.clone();
            lead_binding["role"]["name"] = json!("主控");
            let mut private_binding = binding.clone();
            private_binding["role"]["name"] = json!("另一个角色");
            let turn: Turn = serde_json::from_value(json!({
                "id": "goal", "chat": "chat", "input": "完成目标", "status": "running",
                "tasks": [], "bindings": { "lead": lead_binding, "worker": binding, "private_worker": private_binding }
            }))
            .unwrap();
            let mut prior = turn.clone();
            prior.id = "prior".into();
            prior.status = Status::Completed;
            prior.tasks.push(serde_json::from_value(json!({
                "id": "prior-task", "role": "worker", "batch": 1,
                "instruction": "先前任务", "excerpts": [], "visibility": "group",
                "status": "completed", "result": "先前共享结果"
            })).unwrap());
            prior.host_messages.push(serde_json::from_value(json!({
                "batch": 1, "text": "旧的未核验公告",
                "metrics": { "model": "example/model", "elapsed_ms": 1 }
            })).unwrap());
            store
                .update(|data| {
                    data.turns.extend([prior, turn.clone()]);
                    Ok(())
                })
                .unwrap();
            let scheduler_store = store.clone();
            let run = move |binding: Binding, input: Value| {
                let scheduler_store = scheduler_store.clone();
                async move {
                let initial_nodes = json!([
                    {"id":"public","title":"并行检查","role":"m01","depends_on":[]},
                    {"id":"private","title":"私下核对","role":"m02","depends_on":[]},
                    {"id":"follow","title":"复核产出","role":"m02","depends_on":["public"]},
                    {"id":"optional","title":"候选后续","role":"m01","depends_on":["follow"]}
                ]);
                let response = match input["operation"].as_str().unwrap() {
                    "plan" if input["phase"] == "initial" => {
                        let data = scheduler_store.data.lock().unwrap();
                        let saved = data.turns.last().unwrap();
                        assert!(saved.tasks.is_empty());
                        assert!(saved.topology.is_empty());
                        assert!(saved.schedule_phase == Some(Phase::Planning));
                        if revoke && input.get("validation_error").is_none() {
                            json!({"topology":[{"id":"cycle","title":"循环","role":"m01","depends_on":["cycle"]}]}).to_string()
                        } else {
                            if revoke { assert!(input["validation_error"].as_str().unwrap().contains("循环")); }
                            json!({"topology":initial_nodes}).to_string()
                        }
                    }
                    "plan" => match input["batch"].as_u64().unwrap() {
                        1 if input.get("validation_error").is_none() => {
                            let data = scheduler_store.data.lock().unwrap();
                            let saved = data.turns.last().unwrap();
                            assert_eq!(saved.topology.len(), 4);
                            assert!(saved.tasks.is_empty(), "full plan must be persisted before any dispatch");
                            assert!(saved.schedule_phase == Some(Phase::Dispatching));
                            json!({"decision":"dispatch","state":"未提交的状态","public_announcement":"正在派发。","tasks":[
                                {"role":"worker","instruction":"无效任务","node":"private","excerpts":["改写后的引用"]}
                            ]}).to_string()
                        }
                        1 => {
                            assert_eq!(input["coordinator_state"], "");
                            assert!(input["validation_error"].as_str().unwrap().contains("原文片段"));
                            json!({"decision":"dispatch","state":"第一阶段","public_announcement":"错误公告：私有任务和私有身份","tasks":[
                                {"role":"m01","node":"public","instruction":"公开指令标记","excerpts":[],"visibility":"group","use_tools":false},
                                {"role":"m02","node":"private","instruction":"私有任务","excerpts":["完成目标"],"visibility":"coordinator"}
                            ]}).to_string()
                        }
                        2 => {
                            assert_eq!(input["coordinator_state"], "第一阶段");
                            assert!(input["recent_results"].to_string().contains("私有结果"));
                            if revoke {
                                scheduler_store.turn("goal", |current| {
                                    current.tasks[0].visibility = Visibility::Coordinator;
                                }).unwrap();
                                scheduler_store.turn("prior", |prior| {
                                    prior.tasks[0].visibility = Visibility::Coordinator;
                                }).unwrap();
                            }
                            let mut revised = initial_nodes;
                            revised[2]["title"] = json!("补充复核");
                            revised[2]["depends_on"] = json!(["public","private"]);
                            revised[2]["role"] = json!("host");
                            json!({"decision":"dispatch","state":"第二阶段","topology":revised,"tasks":[
                                {"role":"host","node":"follow","instruction":"后续任务","excerpts":[],"visibility":null}
                            ]}).to_string()
                        }
                        3 if input.get("validation_error").is_none() =>
                            json!({"decision":"complete","state":"提前结束","tasks":[]}).to_string(),
                        3 => {
                            assert!(input["validation_error"].as_str().unwrap().contains("optional"));
                            let mut final_nodes = initial_nodes;
                            final_nodes[2]["title"] = json!("补充复核");
                            final_nodes[2]["depends_on"] = json!(["public","private"]);
                            final_nodes[2]["role"] = json!("host");
                            final_nodes.as_array_mut().unwrap().pop();
                            json!({"decision":"complete","state":"已完成","tasks":[],"topology":final_nodes}).to_string()
                        }
                        _ => panic!("unexpected batch"),
                    },
                    "worker" => match input["assignment"].as_str().unwrap() {
                        "公开指令标记" => {
                            assert_eq!(input["use_tools"], false);
                            let shared = input["shared_outputs"].to_string();
                            assert!(shared.contains("请 另一个角色 完成公开任务。"));
                            assert!(shared.contains("先前共享结果"));
                            assert!(!shared.contains("旧的未核验公告"));
                            assert!(!shared.contains("私有身份"));
                            assert!(!input.to_string().contains("私有任务"));
                            assert_eq!(input["user_excerpts"], json!([]));
                            "公开结果".into()
                        }
                        "私有任务" => {
                            assert!(!input.to_string().contains("公开指令标记"));
                            assert_eq!(input["user_excerpts"], json!(["完成目标"]));
                            "私有结果".into()
                        }
                        "后续任务" => {
                            assert_eq!(binding.role.name, "主控");
                            let data = scheduler_store.data.lock().unwrap();
                            let current = data.turns.last().unwrap();
                            assert_eq!(current.topology[2].title, "补充复核");
                            assert!(current.schedule_phase == Some(Phase::Executing));
                            let material = input["shared_outputs"].to_string();
                            assert_eq!(material.contains("公开结果"), !revoke);
                            assert_eq!(material.contains("先前共享结果"), !revoke);
                            assert!(!material.contains("私有身份"));
                            assert!(!input.to_string().contains("公开指令标记"));
                            assert!(!input.to_string().contains("私有任务"));
                            assert!(!input.to_string().contains("私有结果"));
                            "完成第二阶段".into()
                        }
                        _ => panic!("unexpected assignment"),
                    },
                    "summarize" => {
                        assert_eq!(input["finish_reason"], "complete");
                        assert_eq!(input["reports"].as_array().unwrap().len(), 3);
                        "最终结果".into()
                    }
                    _ => panic!("unexpected operation"),
                };
                (
                    Ok(response),
                    RunMetrics {
                        model: "provider/model".into(),
                        elapsed_ms: 1,
                        tokens: None,
                        execution: None,
                    },
                )
                }
            };
            assert_eq!(
                orchestrate(&store, &chat, &turn, run).await.unwrap(),
                "最终结果"
            );
            let data = store.data.lock().unwrap();
            let saved = &data.turns[1];
            assert!(saved.host_messages[0].verified_public);
            assert!(!saved.host_messages[0].text.contains("私有身份"));
            assert_eq!(
                saved
                    .tasks
                    .iter()
                    .map(|task| task.batch)
                    .collect::<Vec<_>>(),
                [1, 1, 2]
            );
            assert_eq!(saved.plan_metrics.as_ref().unwrap().elapsed_ms, if revoke { 7 } else { 6 });
            assert_eq!(saved.topology.len(), 3);
            assert_eq!(saved.topology_log.len(), 3);
        });
    }

    #[test]
    fn history_only_exposes_completed_shared_outputs_from_the_same_chat() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::load(dir.path().join("store.json")).unwrap();
        let prior: Turn = serde_json::from_value(json!({
            "id": "prior",
            "chat": "chat",
            "input": "先前原文",
            "status": "completed",
            "result": "先前汇总",
            "bindings": { "worker": {
                "role": { "name": "执行者", "description": "测试", "instructions": "", "model": "", "harness": "", "resources": [] },
                "model": { "name": "模型", "provider": "provider", "model": "model", "subscription": false },
                "harness": { "name": "Harness", "program": "dsh", "args": [], "profile": "headless" },
                "resources": []
            }},
            "tasks": [
                { "id": "one", "role": "worker", "instruction": "派发指令", "excerpts": ["先前原文"],
                    "visibility": "coordinator", "status": "completed", "result": "私有结果" },
                { "id": "two", "role": "worker", "instruction": "另一条派发指令", "excerpts": [],
                    "visibility": "group", "status": "completed", "result": "共享结果" }
            ]
        })).unwrap();
        let current = Turn {
            id: "current".into(),
            ..prior.clone()
        };
        let other = Turn {
            id: "other".into(),
            chat: "other-chat".into(),
            ..prior.clone()
        };
        store
            .update(|data| {
                data.turns.extend([prior, other]);
                Ok(())
            })
            .unwrap();
        let (history, shared) = previous_context(&store.data.lock().unwrap(), &current);
        assert_eq!(
            history,
            [json!({ "user": "先前原文", "coordinator": "先前汇总" })]
        );
        assert_eq!(shared, [json!({ "role": "执行者", "output": "共享结果" })]);
    }

    #[test]
    fn rejects_fabricated_reference() {
        assert!(parse_plan("not a plan").is_err());
        let chat = Chat {
            name: "群聊".into(),
            project: "project".into(),
            members: vec!["lead".into(), "worker".into()],
            coordinator: "lead".into(),
            mode: crate::ChatMode::Coordinator,
            visibility: Visibility::Coordinator,
            nicknames: BTreeMap::new(),
            overrides: BTreeMap::new(),
        };
        let turn = Turn {
            id: "turn".into(), chat: "chat".into(), input: "仅允许离线编辑".into(),
            status: Status::Running, tasks: vec![], result: None, plan_metrics: None, summary_metrics: None,
            coordinator_state: String::new(), original_coordinator: None, text_only: false, host_messages: Vec::new(),
            direct_role: None, supplements: Vec::new(),
            topology: Vec::new(), topology_log: Vec::new(),
            schedule_phase: None,
            plan_runs: BTreeMap::new(),
            bindings: serde_json::from_value(json!({ "worker": {
                "role": { "name": "9 号 · 松风", "description": "test", "instructions": "", "model": "", "harness": "", "resources": [] },
                "model": { "name": "model", "provider": "provider", "model": "model", "subscription": false },
                "harness": { "name": "harness", "program": "dsh", "args": [], "profile": "headless" },
                "resources": []
            }})).unwrap(),
        };
        let plan = |excerpt: &str| Plan {
            decision: None,
            state: String::new(),
            public_event: None,
            topology: None,
            tasks: vec![Dispatch {
                role: "worker".into(),
                instruction: "评估".into(),
                excerpts: vec![excerpt.into()],
                visibility: None,
                use_tools: false,
                node: None,
            }],
        };
        assert!(validate_plan(plan("删除用户文件"), &chat, &turn).is_err());
        assert_eq!(
            resolve_worker("9 号", &chat, &turn).as_deref(),
            Ok("worker")
        );
        assert!(resolve_worker("10", &chat, &turn).is_err());
        assert_eq!(resolve_worker("m01", &chat, &turn).as_deref(), Ok("worker"));
        assert!(resolve_worker("m02", &chat, &turn).is_err());
        assert!(next_batch(plan("离线编辑"), &chat, &turn).unwrap().2.is_none());
        let mut public = plan("离线编辑");
        public.tasks[0].visibility = Some(Visibility::Group);
        public.public_event = Some(PublicEvent::Daybreak {
            eliminated: vec![],
            order: vec![9],
            direction: SpeakingDirection::Clockwise,
        });
        assert_eq!(next_batch(public, &chat, &turn).unwrap().2.as_deref(),
            Some("天亮了。昨夜是平安夜。顺时针发言顺序：9 号。请 9 号先发言。"));
        assert!(
            validate_plan(plan("离线编辑"), &chat, &turn).unwrap()[0].visibility
                == Visibility::Coordinator
        );
    }
}
