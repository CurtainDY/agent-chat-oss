export const inject = ["tools", "systemPrompt"];

export function apply(ctx) {
  const prompts = {
    initial: "你是群聊调度主控。先生成覆盖整个用户目标的任务拓扑图，写出节点负责人和前置依赖。交付完整计划 JSON，暂不派发，不模拟成员回复。计划标题中不得包含私有信息。",
    plan: "你是群聊调度主控。依据已经保存的任务拓扑安排下一批派发，需要变更时同时提交完整修订计划。按请求返回 JSON。任务负责人使用成员短编号或 host。不要自行模拟成员回复。角色私有信息只写入主控状态和该角色的私有材料。",
    summarize: "你是群聊主持人。按请求给出简明的最终结果。私有派发和角色私有输出只可用于判定，公开回复遵循请求里的可见性。",
    reply: "你是群聊中的一个成员。按照分配给你的身份、角色指令和可见资料直接回复本次任务。只给出你自己的内容，保留你收到的私有信息，遵守任务规定的可见性。",
  };
  const text = prompts[process.env.AGENT_CHAT_TEXT_STEP] ?? prompts.plan;
  ctx.on("agent/created", ({ agent }) => {
    agent.ctx.tools.restrict({ allow: [] });
    agent.ctx.systemPrompt.section({
      name: "agent-chat-plan",
      order: 0,
      complete: true,
      text,
    });
  });
}
