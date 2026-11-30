use crate::{Id, Result, Status, Task};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Deserialize, Serialize, PartialEq, Eq)]
pub(crate) struct Node {
    pub id: String,
    pub title: String,
    pub role: Id,
    #[serde(default)]
    pub depends_on: Vec<String>,
}

pub(crate) fn revise(
    previous: &[Node],
    proposed: Option<Vec<Node>>,
    dispatched: &[Task],
    resolve: impl Fn(&str) -> Result<Id>,
) -> Result<Vec<Node>> {
    let Some(mut next) = proposed else {
        return Ok(previous.to_vec());
    };
    if next.is_empty() || next.len() > 256 {
        return Err("任务拓扑须有 1 到 256 个节点".into());
    }
    for node in &mut next {
        if node.id.is_empty()
            || node.id.len() > 48
            || !node
                .id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
            || node.title.trim().is_empty()
            || node.title.chars().count() > 200
        {
            return Err("请使用简短的任务节点 ID 和标题".into());
        }
        node.role = resolve(&node.role)?;
    }
    let index: BTreeMap<_, _> = next.iter().map(|node| (node.id.as_str(), node)).collect();
    if index.len() != next.len() {
        return Err("任务节点 ID 重复".into());
    }
    for node in &next {
        let unique: BTreeSet<_> = node.depends_on.iter().collect();
        if unique.len() != node.depends_on.len()
            || node
                .depends_on
                .iter()
                .any(|dependency| !index.contains_key(dependency.as_str()))
        {
            return Err("前置依赖不存在或重复".into());
        }
    }
    let mut visited = BTreeSet::new();
    while visited.len() < next.len() {
        let prior = visited.len();
        for node in &next {
            if node
                .depends_on
                .iter()
                .all(|dependency| visited.contains(dependency.as_str()))
            {
                visited.insert(node.id.as_str());
            }
        }
        if prior == visited.len() {
            return Err("任务拓扑存在循环依赖".into());
        }
    }
    for id in dispatched.iter().filter_map(|task| task.node_id.as_deref()) {
        let old = previous.iter().find(|node| node.id == id);
        if index.get(id).copied() != old {
            return Err("已派发节点须保留原有角色和依赖".into());
        }
    }
    Ok(next)
}

pub(crate) fn validate_dispatch(nodes: &[Node], dispatched: &[Task], tasks: &[Task]) -> Result<()> {
    let mut selected = BTreeSet::new();
    for task in tasks {
        let id = task.node_id.as_deref().ok_or("派发须指定拓扑节点 ID")?;
        let node = nodes
            .iter()
            .find(|node| node.id == id)
            .ok_or("派发节点不在拓扑中")?;
        if node.role != task.role
            || !selected.insert(id)
            || dispatched
                .iter()
                .any(|prior| prior.node_id.as_deref() == Some(id))
        {
            return Err("节点角色不匹配或节点已派发".into());
        }
        if !node.depends_on.iter().all(|dependency| {
            dispatched.iter().any(|prior| {
                prior.node_id.as_ref() == Some(dependency) && prior.status == Status::Completed
            })
        }) {
            return Err("节点的前置任务尚未完成".into());
        }
    }
    Ok(())
}

pub(crate) fn ensure_no_pending(nodes: &[Node], tasks: &[Task]) -> Result<()> {
    let dispatched: BTreeSet<_> = tasks
        .iter()
        .filter_map(|task| task.node_id.as_deref())
        .collect();
    let pending: Vec<_> = nodes
        .iter()
        .filter(|node| !dispatched.contains(node.id.as_str()))
        .map(|node| node.id.as_str())
        .take(8)
        .collect();
    if pending.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "计划仍有未派发节点（{}）。请派发可执行节点，或在修订中移除已无必要的待办。",
            pending.join("、")
        ))
    }
}

pub(crate) fn change_summary(before: &[Node], after: &[Node], batch: usize) -> String {
    let previous: BTreeMap<_, _> = before.iter().map(|node| (&node.id, node)).collect();
    let current: BTreeMap<_, _> = after.iter().map(|node| (&node.id, node)).collect();
    let added = current
        .keys()
        .filter(|id| !previous.contains_key(*id))
        .count();
    let removed = previous
        .keys()
        .filter(|id| !current.contains_key(*id))
        .count();
    let changed = current
        .iter()
        .filter(|(id, node)| previous.get(*id).is_some_and(|old| old != *node))
        .count();
    if added + removed + changed == 0 {
        format!("第 {batch} 批前修订 · 调整节点排列")
    } else {
        format!("第 {batch} 批前修订 · 新增 {added} · 调整 {changed} · 移除 {removed}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(id: &str, dependencies: &[&str]) -> Node {
        Node {
            id: id.into(),
            title: id.into(),
            role: "worker".into(),
            depends_on: dependencies.iter().map(|value| (*value).into()).collect(),
        }
    }

    fn task(id: &str, status: Status) -> Task {
        serde_json::from_value(serde_json::json!({
            "id":id, "node_id":id, "role":"worker", "batch":1,
            "instruction":"测试", "excerpts":[], "visibility":"coordinator", "status":status
        }))
        .unwrap()
    }

    #[test]
    fn topology_requires_completed_dependencies_and_preserves_dispatched_nodes() {
        let resolve = |role: &str| Ok(role.to_owned());
        assert!(revise(
            &[],
            Some(vec![node("a", &["b"]), node("b", &["a"])]),
            &[],
            resolve
        )
        .is_err());
        let nodes = revise(
            &[],
            Some(vec![node("a", &[]), node("b", &["a"])]),
            &[],
            resolve,
        )
        .unwrap();
        assert!(validate_dispatch(
            &nodes,
            &[task("a", Status::Running)],
            &[task("b", Status::Running)]
        )
        .is_err());
        assert!(validate_dispatch(
            &nodes,
            &[task("a", Status::Completed)],
            &[task("b", Status::Running)]
        )
        .is_ok());
        assert!(validate_dispatch(
            &nodes,
            &[task("a", Status::Completed)],
            &[task("a", Status::Running)]
        )
        .is_err());
        assert!(revise(
            &nodes,
            Some(vec![node("b", &[])]),
            &[task("a", Status::Completed)],
            resolve
        )
        .is_err());
    }
}
