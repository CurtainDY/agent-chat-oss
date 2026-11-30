use crate::{error, prepare_turn, start_turn, Config, Id, Result, Store};
use chrono::{DateTime, Local, NaiveTime};
use serde::{Deserialize, Serialize};
use std::time::Duration;
use tauri::{AppHandle, Manager, State};

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct ProjectTask {
    name: String,
    pub(crate) chat: Id,
    input: String,
    daily_time: Option<String>,
    #[serde(default)]
    last_scheduled_date: Option<String>,
    #[serde(default)]
    runs: Vec<TaskRun>,
}

pub(crate) fn clear_chat_records(config: &mut Config, chat: &str, delete: bool) {
    for project in config.projects.values_mut() {
        if delete {
            project.jobs.retain(|_, task| task.chat != chat);
        } else {
            for task in project.jobs.values_mut().filter(|task| task.chat == chat) {
                task.runs.clear();
            }
        }
    }
}
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct TaskRun {
    time: String,
    turn_id: Option<Id>,
    message: Option<String>,
}

pub(crate) fn validate(config: &Config) -> Result<()> {
    for (project_id, project) in &config.projects {
        for task in project.jobs.values() {
            if task.name.trim().is_empty()
                || task.input.trim().is_empty()
                || config
                    .chats
                    .get(&task.chat)
                    .is_none_or(|chat| &chat.project != project_id)
                || task.daily_time.as_ref().is_some_and(|time| {
                    time.len() != 5 || NaiveTime::parse_from_str(time, "%H:%M").is_err()
                })
            {
                return Err("请设置任务名称、同项目的群聊、任务原文和有效的执行时间".into());
            }
        }
    }
    Ok(())
}

pub(crate) fn preserve_runs(previous: &Config, next: &mut Config) {
    for (id, project) in &mut next.projects {
        if let Some(previous_project) = previous.projects.get(id) {
            for (task_id, task) in &mut project.jobs {
                if let Some(previous_task) = previous_project.jobs.get(task_id) {
                    task.runs = previous_task.runs.clone();
                    task.last_scheduled_date = previous_task.last_scheduled_date.clone();
                }
            }
        }
    }
}
impl ProjectTask {
    fn is_due(&self, date: &str, minute: &str) -> bool {
        self.daily_time.as_deref() == Some(minute)
            && self.last_scheduled_date.as_deref() != Some(date)
    }
}

pub(crate) async fn run_clock(app: AppHandle) {
    let mut clock = tokio::time::interval(Duration::from_secs(5));
    loop {
        clock.tick().await;
        if let Err(reason) = run_due(&app, Local::now()) {
            eprintln!("检查定时任务失败：{reason}");
        }
    }
}

fn run_due(app: &AppHandle, now: DateTime<Local>) -> Result<()> {
    let store = app.state::<Store>();
    let date = now.format("%F").to_string();
    let minute = now.format("%H:%M").to_string();
    let mut due = Vec::new();
    {
        let data = store.data.lock().map_err(error)?;
        for (project_id, project) in &data.config.projects {
            for (task_id, task) in &project.jobs {
                if task.is_due(&date, &minute) {
                    due.push((project_id.clone(), task_id.clone()));
                }
            }
        }
    }
    for (project, task) in due {
        if let Err(reason) = launch(app, &store, &project, &task, now, Some((&date, &minute))) {
            eprintln!("启动定时任务失败：{reason}");
        }
    }
    Ok(())
}

fn launch(
    app: &AppHandle,
    store: &Store,
    project: &str,
    task_id: &str,
    now: DateTime<Local>,
    scheduled: Option<(&str, &str)>,
) -> Result<TaskRun> {
    let (run, prepared) = store.update(|data| {
        let task = data
            .config
            .projects
            .get(project)
            .and_then(|value| value.jobs.get(task_id))
            .ok_or("项目任务不存在")?
            .clone();
        if scheduled.is_some_and(|(date, minute)| !task.is_due(date, minute)) {
            return Err("项目任务的计划已变更".into());
        }
        let prepared = prepare_turn(data, task.chat.clone(), task.input, false, None);
        let run = TaskRun {
            time: now.to_rfc3339(),
            turn_id: prepared.as_ref().ok().map(|(_, turn)| turn.id.clone()),
            message: prepared.as_ref().err().cloned(),
        };
        let saved = data
            .config
            .projects
            .get_mut(project)
            .and_then(|project| project.jobs.get_mut(task_id))
            .ok_or("项目任务不存在")?;
        if let Some((date, _)) = scheduled {
            saved.last_scheduled_date = Some(date.to_owned());
        }
        saved.runs.push(run.clone());
        saved.runs.drain(..saved.runs.len().saturating_sub(20));
        Ok((run, prepared.ok()))
    })?;
    if let Some((chat, turn)) = prepared {
        start_turn(app.clone(), store, chat, turn)?;
    }
    Ok(run)
}

#[tauri::command]
pub(crate) fn run_project_task(
    app: AppHandle,
    store: State<'_, Store>,
    project_id: Id,
    task_id: Id,
) -> Result<TaskRun> {
    launch(&app, &store, &project_id, &task_id, Local::now(), None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn daily_task_only_runs_once_per_local_day() {
        let mut task = ProjectTask {
            name: "Briefing".into(),
            chat: "chat".into(),
            input: "Summarize".into(),
            daily_time: Some("09:30".into()),
            last_scheduled_date: None,
            runs: vec![],
        };
        assert!(!task.is_due("2026-11-30", "09:29"));
        assert!(task.is_due("2026-11-30", "09:30"));
        task.last_scheduled_date = Some("2026-11-30".into());
        assert!(!task.is_due("2026-11-30", "09:30"));
        assert!(task.is_due("2026-12-01", "09:30"));
    }
}
