use crate::{error, id, Data, Id, Result, Status, Store, Visibility};
use http_body_util::{BodyExt, Full, Limited};
use hyper::{
    body::{Bytes, Incoming},
    header, Request, Response, StatusCode,
};
use hyper_util::rt::TokioIo;
use serde_json::{json, Value};
use std::{convert::Infallible, sync::Arc, time::Duration};
use tauri::{AppHandle, Manager};
use tokio::{net::TcpListener, task::JoinSet};

#[derive(Clone)]
pub(crate) struct Access {
    pub app: AppHandle,
    pub chat: Id,
}

pub(crate) struct Server {
    config: Value,
    runner: tokio::task::JoinHandle<()>,
}

impl Drop for Server {
    fn drop(&mut self) {
        self.runner.abort();
    }
}

impl Server {
    pub(crate) async fn launch(access: Access) -> Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.map_err(error)?;
        let address = listener.local_addr().map_err(error)?;
        let host = address.to_string();
        let token = format!("Bearer {}{}", id(), id());
        let config = json!({
            "serverName":"agent_chat_history", "transport":"http", "url":format!("http://{host}/mcp"),
            "headers":{"Authorization":token}
        });
        let scope = Arc::new(Scope {
            access,
            token,
            host,
        });
        let runner = tokio::spawn(async move {
            let mut clients = JoinSet::new();
            loop {
                tokio::select! {
                    accepted = listener.accept() => {
                        let Ok((socket, _)) = accepted else { break };
                        if clients.len() >= 8 { continue; }
                        let scope = scope.clone();
                        clients.spawn(async move {
                            let service = hyper::service::service_fn(move |req| handle(scope.clone(), req));
                            let connection = hyper::server::conn::http1::Builder::new()
                                .keep_alive(false).serve_connection(TokioIo::new(socket), service);
                            let _ = tokio::time::timeout(Duration::from_secs(5), connection).await;
                        });
                    }
                    _ = clients.join_next(), if !clients.is_empty() => {}
                }
            }
        });
        Ok(Self { config, runner })
    }

    pub(crate) fn config(&self) -> &Value {
        &self.config
    }
}

struct Scope {
    access: Access,
    token: String,
    host: String,
}

fn response(status: StatusCode, value: Option<Value>) -> Response<Full<Bytes>> {
    let mut output = Response::new(Full::new(
        value
            .map(|value| value.to_string())
            .unwrap_or_default()
            .into(),
    ));
    *output.status_mut() = status;
    output.headers_mut().insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static("application/json"),
    );
    output
}

async fn handle(
    scope: Arc<Scope>,
    req: Request<Incoming>,
) -> std::result::Result<Response<Full<Bytes>>, Infallible> {
    let reject = |status| Ok(response(status, None));
    let headers = req.headers();
    if headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
        != Some(&scope.host)
        || headers.contains_key(header::ORIGIN)
        || req.uri().path() != "/mcp"
    {
        return reject(StatusCode::FORBIDDEN);
    }
    if headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        != Some(&scope.token)
    {
        return reject(StatusCode::UNAUTHORIZED);
    }
    if req.method() != hyper::Method::POST {
        return reject(StatusCode::METHOD_NOT_ALLOWED);
    }
    let Ok(body) = Limited::new(req.into_body(), 64 * 1024).collect().await else {
        return reject(StatusCode::PAYLOAD_TOO_LARGE);
    };
    let Ok(input) = serde_json::from_slice::<Value>(&body.to_bytes()) else {
        return reject(StatusCode::BAD_REQUEST);
    };
    if input["jsonrpc"] != "2.0" || !input.is_object() {
        return reject(StatusCode::BAD_REQUEST);
    }
    let Some(id) = input.get("id") else {
        return reject(StatusCode::ACCEPTED);
    };
    let result = match input["method"].as_str() {
        Some("initialize") => Ok(json!({
            "protocolVersion": if input["params"]["protocolVersion"] == "2025-03-26" { "2025-03-26" } else { "2025-06-18" },
            "capabilities":{"tools":{}}, "serverInfo":{"name":"agent-chat-history","version":"1"}
        })),
        Some("ping") => Ok(json!({})),
        Some("tools/list") => Ok(json!({"tools":[
            {"name":"chat_history","description":"读取本群获准公开的消息。message_id 返回该条全文。",
                "inputSchema":{"type":"object","properties":{
                "rounds":{"type":"integer"},"round_id":{"type":"string"},"message_id":{"type":"string"},
                "before_id":{"type":"string"},"limit":{"type":"integer"}}}},
            {"name":"chat_members","description":"读取本群成员角色 ID 和昵称。",
                "inputSchema":{"type":"object","properties":{}}}
        ]})),
        Some("tools/call") => {
            let store = scope.access.app.state::<Store>();
            let queried = store.data.lock().map_err(error).and_then(|data| {
                query(
                    &data,
                    &scope.access.chat,
                    input["params"]["name"].as_str().unwrap_or_default(),
                    &input["params"]["arguments"],
                )
            });
            Ok(match queried {
                Ok(value) => json!({"content":[{"type":"text","text":value.to_string()}]}),
                Err(message) => json!({"isError":true,"content":[{"type":"text","text":message}]}),
            })
        }
        _ => Err(json!({"code":-32601,"message":"Method not found"})),
    };
    Ok(response(
        StatusCode::OK,
        Some(match result {
            Ok(value) => json!({"jsonrpc":"2.0","id":id,"result":value}),
            Err(error) => json!({"jsonrpc":"2.0","id":id,"error":error}),
        }),
    ))
}

fn query(data: &Data, chat_id: &str, tool: &str, args: &Value) -> Result<Value> {
    let chat = data.config.chats.get(chat_id).ok_or("群聊不存在")?;
    if tool == "chat_members" {
        let members: Vec<_> = chat
            .members
            .iter()
            .filter_map(|id| {
                let role = data.config.roles.get(id)?;
                Some(json!({"id":id,"name":chat.nicknames.get(id).unwrap_or(&role.name)}))
            })
            .collect();
        return Ok(json!({"members":members}));
    }
    if tool != "chat_history" {
        return Err("未知历史工具".into());
    }
    let rounds = args["rounds"].as_u64().unwrap_or(4).clamp(1, 20) as usize;
    let limit = args["limit"].as_u64().unwrap_or(20).clamp(1, 50) as usize;
    let round_id = args["round_id"].as_str();
    let message_id = args["message_id"].as_str();
    let before = args["before_id"].as_str();
    let mut messages = Vec::new();
    for turn in data
        .turns
        .iter()
        .rev()
        .filter(|turn| turn.chat == chat_id && round_id.is_none_or(|round| turn.id == round))
        .take(
            if round_id.is_some() || message_id.is_some() || before.is_some() {
                usize::MAX
            } else {
                rounds
            },
        )
    {
        let mut entries: Vec<_> = turn
            .host_messages
            .iter()
            .filter(|item| item.verified_public)
            .map(|item| {
                (
                    item.batch,
                    format!("{}:host:{}", turn.id, item.batch),
                    "主控",
                    item.text.as_str(),
                )
            })
            .collect();
        entries.extend(
            turn.tasks
                .iter()
                .filter(|task| {
                    task.visibility == Visibility::Group && task.status == Status::Completed
                })
                .filter_map(|task| {
                    Some((
                        task.batch,
                        task.id.clone(),
                        turn.bindings.get(&task.role)?.role.name.as_str(),
                        task.result.as_deref()?,
                    ))
                }),
        );
        entries.sort_by_key(|entry| entry.0);
        messages.extend(
            entries
                .into_iter()
                .rev()
                .map(|(_, id, speaker, text)| (turn.id.as_str(), id, speaker, text)),
        );
    }
    let mut index = 0;
    if let Some(before) = before {
        index = messages
            .iter()
            .position(|(_, id, _, _)| id == before)
            .ok_or("找不到当前群公开消息")?
            + 1;
    }
    let values: Vec<_> = messages.into_iter().skip(index)
        .filter(|(_, id, _, _)| message_id.is_none_or(|requested| id == requested)).take(limit)
        .map(|(round, id, speaker, text)| json!({"round_id":round,"message_id":id,"speaker":speaker,
            "text":if message_id.is_some() { text.to_owned() } else { text.chars().take(4000).collect() }}))
        .collect();
    if message_id.is_some() && values.is_empty() {
        return Err("找不到当前群公开消息".into());
    }
    Ok(json!({"messages":values}))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn known_ids_never_bypass_chat_or_visibility_scope() {
        let data: Data = serde_json::from_value(json!({
            "config":{"harnesses":{},"models":{},"resources":{},"roles":{},"projects":{},"chats":{
                "ours":{"name":"群聊","project":"project","members":[],"coordinator":"host","mode":"coordinator","visibility":"group"}
            }},
            "turns":[
                {"id":"local","chat":"ours","input":"原始输入","status":"completed","bindings":{},"tasks":[],
                 "host_messages":[
                    {"batch":1,"text":"未核验私密通告","metrics":{"model":"test","elapsed_ms":0}},
                    {"batch":2,"text":"群内公告","verified_public":true,"metrics":{"model":"test","elapsed_ms":0}}
                 ]},
                {"id":"foreign","chat":"elsewhere","input":"群外输入","status":"completed","bindings":{},"tasks":[],
                 "host_messages":[{"batch":2,"text":"群外公告","verified_public":true,"metrics":{"model":"test","elapsed_ms":0}}]}
            ]
        })).unwrap();
        for forbidden in ["foreign:host:2", "local:host:1"] {
            assert!(query(
                &data,
                "ours",
                "chat_history",
                &json!({"message_id":forbidden})
            )
            .is_err());
        }
        assert_eq!(
            query(
                &data,
                "ours",
                "chat_history",
                &json!({"message_id":"local:host:2"})
            )
            .unwrap()["messages"][0]["text"],
            "群内公告"
        );
    }
}
