"use strict";

const invoke = window.__TAURI__.core.invoke;
const byId = (id) => document.getElementById(id);
const sections = { projects: "项目", roles: "角色", resources: "资源", models: "模型配置", harnesses: "Harness 配置" };
const kinds = { skill: "Skill", mcp: "MCP", knowledge: "知识库" };
const defaultHarness = { name: "DeepSeekHarness", program: "", args: [], profile: "headless" };
const resourceSections = { skill: "Skill", mcp: "MCP", harness: "Harness", knowledge: "知识库" };
const managementSections = { roles: "角色管理", resources: "资源管理", market: "市场", models: "模型配置" };
const statuses = { running: "运行中", completed: "已完成", failed: "失败", stopped: "已停止" };
const visibility = { coordinator: "仅主控可见", group: "群内角色可见" };
let data;
let page = "projects";
let selected;
let resourceSection = "skill";
let managementPage = "roles";
const drafts = new Map();
const draftRecipients = new Map();
const resumeDrafts = new Map();
const pendingSubmissions = new Map();
const textOnlyChats = new Set();
let workspaceKey;
const expandedProjects = new Set();
const compactChat = window.matchMedia("(max-width: 920px)");
let chatPanel = "members";
let chatPanelOpen;
let chatSettingsForm;
let selectedTaskBatch = "";
const topologyViews = new Map();
let expandedTopology;
let snapshotRequest = 0;
let appliedSnapshot = 0;
const navSymbols = { roles: "◉", models: "◇" };
let saving = false;

function node(tag, text, className) {
  const element = document.createElement(tag);
  if (text != null) element.textContent = text;
  if (className) element.className = className;
  return element;
}

function button(text, callback, className) {
  const element = node("button", text, className);
  element.type = "button";
  element.addEventListener("click", callback);
  return element;
}

function problem(error, target = "error") {
  const box = byId(target);
  box.textContent = error ? String(error) : "";
  box.hidden = !error;
}

function label(title, input) {
  const element = node("label", title, "field");
  element.append(input);
  return element;
}

function control(name, value, multiline = false, required = true) {
  const element = node(multiline ? "textarea" : "input");
  element.name = name;
  element.value = value ?? "";
  element.required = required;
  return element;
}

function select(name, entries, current, empty) {
  const element = node("select");
  element.name = name;
  if (empty) element.add(new Option(empty, ""));
  for (const [key, title] of entries) element.add(new Option(title, key));
  if (current != null) element.value = current;
  return element;
}

function checks(name, entries, current, title) {
  const fieldset = node("fieldset");
  fieldset.append(node("legend", title));
  for (const [key, title] of entries) {
    const checkbox = node("input");
    checkbox.type = "checkbox";
    checkbox.name = name;
    checkbox.value = key;
    checkbox.checked = current.includes(key);
    const field = node("label");
    field.append(checkbox, " ", title);
    fieldset.append(field);
  }
  return fieldset;
}

function names(items) {
  return Object.entries(items).map(([key, item]) => [key, item.name]);
}

async function saveConfiguration(config, credential = null) {
  const minimaxCredential = credential?.provider ? credential : null;
  const compatibleCredential = credential?.endpoint ? credential : null;
  await invoke("save_config", { config, minimaxCredential, compatibleCredential });
  data.config = config;
}

function edit(title, fields, save, onSaved, onCancel) {
  const dialog = byId("editor");
  byId("edit-title").textContent = title;
  byId("fields").replaceChildren(...fields);
  problem(null, "edit-error");
  byId("edit-form").onsubmit = async (event) => {
    event.preventDefault();
    if (saving) return;
    saving = true;
    const config = structuredClone(data.config);
    try {
      const minimaxCredential = save(config, new FormData(event.currentTarget)) ?? null;
      await saveConfiguration(config, minimaxCredential);
      dialog.close();
      render();
      onSaved?.();
    } catch (error) {
      problem(error, "edit-error");
    } finally {
      saving = false;
    }
  };
  const cancel = () => {
    if (saving) return;
    dialog.close();
    onCancel?.();
  };
  byId("cancel").onclick = cancel;
  byId("close-editor").onclick = cancel;
  dialog.oncancel = (event) => { event.preventDefault(); cancel(); };
  dialog.showModal();
}

const deepseekModels = [["deepseek-flash", "DeepSeek Flash"], ["deepseek-v4-pro", "DeepSeek V4 Pro"]];
const minimaxModels = [
  ["MiniMax-M3.1-Flash", "MiniMax M3.1 Flash"],
  ["MiniMax-M3", "MiniMax M3"],
  ["MiniMax-M2.7", "MiniMax M2.7"],
  ["MiniMax-M2.7-highspeed", "MiniMax M2.7 Highspeed"],
];

function modelHarnessChoice(config, item) {
  const entries = [["default", "DeepSeekHarness（默认）"], ["pi", "Pi Coding Agent"], ["claude_code", "Claude Code"]];
  let current = "default";
  if (item.harness && (item.harness.name !== defaultHarness.name || item.harness.program ||
      item.harness.args.length || item.harness.profile !== defaultHarness.profile)) {
    entries.push(["existing", item.harness.name + "（现有配置）"]);
    current = "existing";
  }
  entries.push(...names(config.harnesses).map(([id, name]) => ["profile:" + id, name]));
  const selected = ["pi", "claude_code"].includes(item.engine) ? item.engine :
    item.harness_id ? "profile:" + item.harness_id : current;
  return select("harness_choice", entries, selected);
}

function memberHarnessChoice(config, current, inheritedLabel) {
  const entries = [
    ["runtime:dsh", "DeepSeekHarness"],
    ["runtime:pi", "Pi Coding Agent"],
    ["runtime:claude_code", "Claude Code"],
    ...names(config.harnesses).map(([id, name]) => ["profile:" + id, name]),
  ];
  if (current && !entries.some(([id]) => current === id)) {
    entries.push([current, (config.harnesses[current]?.name ?? "现有配置") + "（旧配置）"]);
  }
  return select("harness", entries, current || "", inheritedLabel);
}

function harnessName(config, model, selection) {
  const runtime = { "runtime:dsh": defaultHarness.name, "runtime:pi": "Pi Coding Agent", "runtime:claude_code": "Claude Code" };
  if (runtime[selection]) return runtime[selection];
  if (selection?.startsWith("profile:")) return config.harnesses[selection.slice(8)]?.name;
  if (model?.engine === "pi") return runtime["runtime:pi"];
  if (model?.engine === "claude_code") return runtime["runtime:claude_code"];
  return config.harnesses[model?.harness_id]?.name ?? model?.harness?.name ??
    config.harnesses[selection]?.name ?? defaultHarness.name;
}

function chosenHarness(config, item, selection) {
  if (selection.startsWith("profile:")) return config.harnesses[selection.slice("profile:".length)];
  if (["pi", "claude_code"].includes(selection)) return null;
  return selection === "existing" ? item.harness : defaultHarness;
}

function modelFields(config, item, harnessChoice) {
  const suppliers = new Map([
    ["deepseek-official", "DeepSeek API"],
    ["codex", "Codex 订阅"],
    ["minimax-cn", "MiniMax（中国站）"],
    ["minimax", "MiniMax（国际站）"],
    ["openai", "OpenAI API"],
    ["anthropic", "Anthropic"],
    ["moonshotai", "Kimi"],
    ["zai", "智谱"],
    ["ollama-local", "Ollama（本机）"],
    ["chat-completions", "自定义 Chat Completions"],
  ]);
  for (const model of Object.values(config.models)) {
    if (!model.subscription && !suppliers.has(model.provider)) suppliers.set(model.provider, model.provider);
  }
  const initial = item.subscription ? "codex" : item.provider ?? "deepseek-official";
  const supplier = select("supplier", [...suppliers, ["__custom__", "自定义 DSH 供应商"]], initial);
  const supplierField = label("供应商", supplier);
  const route = control("provider", item.provider);
  const routeField = label("DSH 供应商 ID", route);
  const picker = select("model_choice", [], null, "选择模型");
  const pickerField = label("模型", picker);
  const manual = control("model", item.model, false, false);
  const manualField = label("自定义模型 ID", manual);
  const account = node("section", null, "subscription-card");
  const minimaxToken = control("minimax_token", "", false, false);
  minimaxToken.type = "password";
  minimaxToken.autocomplete = "off";
  minimaxToken.placeholder = "输入 MiniMax API Key 或订阅令牌";
  const tokenField = label("MiniMax 令牌", minimaxToken);
  const minimaxHint = node("p", "令牌存入系统凭据服务。留空沿用已有令牌或供应商配置。", "muted");
  const anthropicCredential = control("credential_env", item.provider === "anthropic" ? item.credential_env : null, false, false);
  anthropicCredential.placeholder = "ANTHROPIC_API_KEY";
  const anthropicField = label("Claude Code API Key 环境变量（可选）", anthropicCredential);
  const endpoint = control("endpoint", item.endpoint, false, false);
  const credentialEnv = control("credential_env", item.credential_env, false, false);
  const compatibleToken = control("compatible_token", "", false, false);
  compatibleToken.type = "password";
  compatibleToken.autocomplete = "off";
  const compatible = node("section", null, "subscription-card");
  const catalogStatus = node("p", null, "muted");
  let compatibleModels = [];
  const loadModels = button("获取模型列表", async () => {
    const address = endpoint.value.trim();
    loadModels.disabled = true;
    try {
      const ids = await invoke("compatible_catalog", {
        baseUrl: address, credentialEnv: credentialEnv.value.trim() || null,
        draftToken: compatibleToken.value.trim() || null,
      });
      if (compatible.hidden || address !== endpoint.value.trim()) return;
      compatibleModels = ids.map((id) => [id, id]);
      catalogStatus.textContent = "找到 " + ids.length + " 个模型";
      populateModels(picker.value === "__manual__" ? manual.value : picker.value);
    } catch (error) {
      catalogStatus.textContent = String(error);
    } finally {
      loadModels.disabled = false;
    }
  });
  compatible.append(label("服务地址", endpoint), label("API Key 环境变量", credentialEnv),
    label("API Key（留空沿用已有配置）", compatibleToken), loadModels, catalogStatus);
  const accountHeader = node("div", null, "subscription-header");
  const accountStatus = node("p", "检查当前 DeepSeekHarness 配置是否已授权。", "muted");
  let accountModels = [];
  let authorized = false;
  const refreshAccount = button("检查授权", async () => {
    if (account.hidden) return;
    const selection = harnessChoice.value;
    refreshAccount.disabled = true;
    authorize.disabled = true;
    const pi = selection === "pi";
    accountStatus.textContent = "正在检查订阅授权与模型目录…";
    try {
      const harness = chosenHarness(config, item, selection);
      if (pi) {
        const models = await invoke("pi_catalog", { provider: route.value });
        if (!account.isConnected || harnessChoice.value !== selection) return;
        accountModels = models.map((id) => [id, id]);
        authorize.hidden = true;
        accountStatus.textContent = models.length ? "Pi 已授权 · " + models.length + " 个目录模型" :
          "请在本机 Pi 中运行 /login 并选择 Codex，再检查授权。";
        populateModels(manual.value.trim() || picker.value);
        return;
      }
      const result = await invoke("codex_catalog", { harness, provider: route.value });
      if (!account.isConnected || selection !== harnessChoice.value) return;
      accountModels = result.models.filter((model) => !/astra/i.test(model.id)).map((model) => [model.id, model.name]);
      authorized = result.subscription;
      authorize.hidden = authorized || route.value !== "openai-codex";
      const source = result.subscriptionRoute === "native" ? "DSH 原生" :
        result.subscriptionRoute === "plugin" ? "DSH 订阅插件" : "DSH";
      accountStatus.textContent = result.subscription
        ? source + "已授权 · " + (result.catalogError ? "模型目录暂不可用" : accountModels.length + " 个目录模型")
        : "当前 DSH 配置没有可用的订阅授权。";
      if (supplier.value === "codex") populateModels(manual.value.trim() || (picker.value === "__manual__" ? "" : picker.value));
    } catch (error) {
      accountStatus.textContent = String(error);
    } finally {
      refreshAccount.disabled = false;
      authorize.disabled = false;
      if (selection !== harnessChoice.value && account.isConnected && supplier.value === "codex") refreshAccount.click();
    }
  });
  const authorize = button("授权 Codex", async () => {
    const selection = harnessChoice.value;
    authorize.disabled = true;
    refreshAccount.disabled = true;
    accountStatus.textContent = "正在打开系统浏览器，等待 DSH 收到授权回调…";
    try {
      await invoke("authorize_dsh_codex", { harness: chosenHarness(config, item, selection) });
      if (!account.isConnected || supplier.value !== "codex" || selection !== harnessChoice.value) return;
      authorized = true;
      authorize.hidden = true;
      refreshAccount.disabled = false;
      refreshAccount.click();
      if (picker.value && (picker.value !== "__manual__" || manual.value.trim())) {
        account.closest("form")?.querySelector("[data-model-test]")?.click();
      }
    } catch (error) {
      accountStatus.textContent = String(error);
    } finally {
      if (!authorized) {
        refreshAccount.disabled = false;
        authorize.disabled = false;
        if (selection !== harnessChoice.value && account.isConnected && supplier.value === "codex") refreshAccount.click();
      }
    }
  });
  authorize.hidden = true;
  const accountActions = node("div", null, "subscription-actions");
  const piModelsAction = button("获取 Pi 模型列表", async () => {
    const provider = route.value.trim();
    piModelsAction.disabled = true;
    try {
      if (!provider) throw Error("请先填写供应商 ID");
      const ids = await invoke("pi_catalog", { provider });
      if (!piModelsAction.isConnected || harnessChoice.value !== "pi" || provider !== route.value) return;
      piModels = ids.map((id) => [id, id]);
      piStatus.textContent = "找到 " + ids.length + " 个模型";
      populateModels(picker.value === "__manual__" ? manual.value : picker.value);
    } catch (error) {
      piStatus.textContent = String(error);
    } finally {
      piModelsAction.disabled = false;
    }
  });
  let piModels = [];
  const piStatus = node("p", null, "muted");
  const piCatalog = node("div");
  piCatalog.append(piModelsAction, piStatus);
  accountActions.append(refreshAccount, authorize);
  accountHeader.append(node("strong", "Codex 订阅授权"), accountActions);
  account.append(accountHeader, accountStatus,
    node("p", "DeepSeekHarness 和 Pi 使用各自的授权配置。", "muted"));


  function populateModels(current) {
    const saved = Object.values(config.models)
      .filter((model) => {
        const provider = model.subscription && model.provider === "codex" ? "openai-codex" : model.provider;
        return provider === route.value && model.subscription === (supplier.value === "codex");
      })
      .map((model) => [model.model, model.name]);
    const available = !compatible.hidden ? compatibleModels : supplier.value === "codex" ? accountModels :
      harnessChoice.value === "pi" && piModels.length ? piModels :
      supplier.value === "deepseek-official" ? deepseekModels :
      ["minimax", "minimax-cn"].includes(supplier.value) ? minimaxModels : [];
    const entries = new Map([...saved, ...available]);
    picker.replaceChildren(new Option("选择模型", ""),
      ...[...entries].map(([id, name]) => new Option(name, id)),
      new Option("手动输入模型 ID", "__manual__"));
    if (current && current !== "__manual__" && !entries.has(current)) {
      manual.value = current;
      current = "__manual__";
    }
    picker.value = current || (entries.size ? "" : "__manual__");
    updateManual();
  }

  function updateManual() {
    manualField.hidden = picker.value !== "__manual__";
    manual.disabled = manualField.hidden;
    manual.required = !manualField.hidden;
    picker.required = manualField.hidden;
  }

  function changeSupplier(current, originalRoute) {
    const selected = supplier.value;
    anthropicCredential.disabled = anthropicField.hidden = selected !== "anthropic";
    const custom = selected === "__custom__";
    const normalRoute = selected === "codex" ? "openai-codex" : custom ? "" : selected;
    route.value = selected === "codex" && originalRoute === "codex" ? normalRoute : originalRoute ?? normalRoute;
    routeField.hidden = !(custom || (selected === "codex" && route.value !== normalRoute));
    account.hidden = selected !== "codex" || harnessChoice.value === "claude_code";
    const isCompatible = ["ollama-local", "chat-completions"].includes(selected);
    compatible.hidden = !isCompatible;
    piCatalog.hidden = harnessChoice.value !== "pi" || isCompatible || selected === "codex";
    for (const field of [endpoint, credentialEnv, compatibleToken]) field.disabled = !isCompatible;
    endpoint.required = isCompatible;
    if (selected === "ollama-local" && !endpoint.value) endpoint.value = "http://127.0.0.1:11434/v1";
    const usesMiniMax = ["minimax", "minimax-cn"].includes(selected);
    tokenField.hidden = minimaxHint.hidden = !usesMiniMax;
    minimaxToken.disabled = !usesMiniMax;
    populateModels(current);
    if (selected === "codex" && !account.hidden) {
      queueMicrotask(() => {
        if (account.isConnected && supplier.value === "codex" && !refreshAccount.disabled) refreshAccount.click();
      });
    }
  }

  picker.onchange = updateManual;
  supplier.onchange = () => {
    manual.value = "";
    minimaxToken.value = "";
    endpoint.value = credentialEnv.value = compatibleToken.value = catalogStatus.textContent = "";
    compatibleModels = [];
    piModels = [];
    piStatus.textContent = "";
    changeSupplier();
  };
  route.onchange = () => populateModels(picker.value);
  function changeHarness(current, provider) {
    piModels = [];
    piStatus.textContent = "";
    accountModels = [];
    authorized = false;
    authorize.hidden = true;
    changeSupplier(current, provider);
  }
  harnessChoice.onchange = () => changeHarness(picker.value === "__manual__" ? manual.value : picker.value, route.value);
  changeHarness(item.model, item.provider);
  return [supplierField, routeField, account, compatible, piCatalog, pickerField, manualField, tokenField, minimaxHint, anthropicField];
}


function modelDraft(form, existing) {
  const { name, provider, model, model_choice, supplier, minimax_token,
    endpoint, credential_env, compatible_token } = Object.fromEntries(form);
  const modelId = model_choice === "__manual__" ? model?.trim() : model_choice;
  if (!provider?.trim() || !modelId) throw Error("请选择供应商和模型");
  return {
    model: {
      ...existing,
      name: name.trim() || modelId, provider: provider.trim(), model: modelId,
      subscription: supplier === "codex",
      endpoint: endpoint?.trim() || null,
      credential_env: credential_env?.trim() || null,
    },
    token: (compatible_token || minimax_token)?.trim() || null,
  };
}

function connectionTest(existing) {
  const panel = node("section", null, "connection-test");
  const result = node("div");
  result.setAttribute("role", "status");
  const action = button("测试连接", async () => {
    action.disabled = true;
    result.replaceChildren(node("p", "正在通过所选 Harness 测试…", "muted"));
    try {
      const form = new FormData(byId("edit-form"));
      const draft = modelDraft(form, existing);
      const selection = form.get("harness_choice");
      const harnessChoice = selection === "existing" ? "" : selection.startsWith("profile:") ? selection :
        "runtime:" + (selection === "default" ? "dsh" : selection);
      const response = await invoke("test_model", { model: draft.model, testToken: draft.token, harnessChoice });
      result.replaceChildren(node("p", response.ok ? "连接成功 · " + response.reply : response.message,
        response.ok ? "test-success" : "test-error"), usageLine(response.metrics));
    } catch (error) {
      result.replaceChildren(node("p", String(error), "test-error"));
    } finally {
      action.disabled = false;
    }
  });
  action.dataset.modelTest = "";
  panel.append(action, result);
  return panel;
}

function openEntry(type, id, options = {}) {
  const config = data.config;
  const item = options.initial ?? config[type][id] ?? (type === "resources" ? { kind: resourceSection } : {});
  const name = label("名称", control("name", item.name));
  const fields = [name];
  const text = (title, key, multiline, required) => label(title, control(key, item[key], multiline, required));
  if (type === "models") {
    const harnessChoice = modelHarnessChoice(config, item);
    fields.push(label("测试与模型目录使用的 Harness", harnessChoice),
      ...modelFields(config, item, harnessChoice), connectionTest(item));
  } else if (type === "resources") {
    const kind = item.kind;
    fields.push(text(kind === "mcp" ? "MCP JSON 配置" : kind === "skill" ? "Skill 内容" : "知识内容", "content", true));
    if (kind === "mcp" && item.content) {
      try {
        if (JSON.parse(item.content)?.marketplaceSetupRequired === true) {
          fields.push(node("p", "补齐本机服务名、命令和参数或连接地址后，删除 marketplaceSetupRequired 再保存。", "muted"));
        }
      } catch {
        // An existing invalid configuration must still be editable.
      }
    }
  } else if (type === "harnesses") {
    const profile = control("profile", item.profile ?? defaultHarness.profile);
    const program = control("program", item.program, false, false);
    program.placeholder = "留空自动查找 DeepSeekHarness";
    fields.push(label("DSH profile", profile), label("启动程序绝对路径", program));
  } else if (type === "roles") {
    const modelChoice = select("model", names(config.models), item.model, "选择模型");
    modelChoice.required = true;
    fields.push(text("调度描述", "description", true), text("角色工作指令", "instructions", true, false),
      label("模型", modelChoice),
      label("Harness", memberHarnessChoice(config, item.harness ?? (id ? "" : "runtime:dsh"),
        "沿用原有运行方式（默认 DeepSeekHarness）")),
      button("配置所选模型 / 新建模型", () => {
        const form = new FormData(byId("edit-form"));
        const existingId = form.get("model") || undefined;
        const modelId = existingId ?? crypto.randomUUID();
        const initial = { ...item, ...Object.fromEntries(form), resources: form.getAll("resources") };
        byId("editor").close();
        openEntry("models", existingId, {
          entryId: modelId,
          onSaved: () => openEntry(type, id, { ...options, initial: { ...initial, model: modelId } }),
          onCancel: () => openEntry(type, id, { ...options, initial }),
        });
      }),
      checks("resources", names(config.resources), item.resources ?? [], "绑定资源"));
    fields.push(button("发现本机资源", () => {
      const form = new FormData(byId("edit-form"));
      const initial = { ...item, ...Object.fromEntries(form), resources: form.getAll("resources") };
      byId("editor").close();
      const reopen = () => openEntry(type, id, { ...options, initial });
      openLocalResources("skill", true, reopen);
    }));
  } else {
    fields.push(label("工作目录", control("directory", item.directory, false, false)),
      label("默认模型", select("default_model", names(config.models), item.default_model, "使用角色模型")),
      checks("default_resources", names(config.resources), item.default_resources ?? [], "默认资源"));
    fields.push(checks("members", names(config.roles), Object.keys(item.members ?? {}), "项目成员"));
    fields.push(button("＋ 新建角色", () => {
      const form = new FormData(byId("edit-form"));
      const initial = projectFromForm(form, item);
      const roleId = crypto.randomUUID();
      byId("editor").close();
      openEntry("roles", undefined, {
        entryId: roleId,
        onSaved: () => openEntry(type, id, { ...options, initial: { ...initial, members: { ...initial.members, [roleId]: {} } } }),
        onCancel: () => openEntry(type, id, { ...options, initial }),
      });
    }));
  }
  const entryId = id ?? options.entryId ?? crypto.randomUUID();
  const entryName = type === "resources"
    ? (item.kind === "knowledge" ? "知识条目" : kinds[item.kind]) : sections[type];
  edit((id ? "编辑" : "新建") + entryName, fields, (next, form) => {
    const value = Object.fromEntries(form);
    if (type === "models") {
      const draft = modelDraft(form, id ? item : null);
      next.models[entryId] = draft.model;
      if (!draft.token) return null;
      return draft.model.endpoint ? { endpoint: draft.model.endpoint, token: draft.token } :
        { provider: draft.model.provider, token: draft.token };
    }
    if (type === "roles") {
      value.resources = form.getAll("resources");
    }
    if (type === "resources") value.kind = item.kind;
    if (type === "harnesses") {
      value.name = value.name.trim();
      value.profile = value.profile.trim();
      value.program = value.program.trim();
      value.args = item.args ?? [];
    }
    if (type === "projects") {
      next.projects[entryId] = projectFromForm(form, item);
      return;
    }
    next[type][entryId] = value;
  }, options.onSaved ?? (type === "projects" && !id ? () => navigate("project", entryId) : undefined), options.onCancel);
}

function projectFromForm(form, item) {
  const resources = form.getAll("default_resources");
  return {
    ...item, name: form.get("name"), directory: form.get("directory")?.trim() || null,
    default_model: form.get("default_model") || null, default_resources: resources.length ? resources : null,
    members: Object.fromEntries(form.getAll("members").map((id) => [id, item.members?.[id] ?? {}])),
  };
}

function chatMemberName(config, chat, id) {
  return chat.nicknames?.[id] ?? config.roles[id]?.name ?? "群成员";
}

function effectiveMember(config, projectId, roleId, chat) {
  const project = config.projects[projectId];
  const member = project.members[roleId];
  const override = chat?.overrides?.[roleId];
  return {
    model: override?.model ?? member.model ?? project.default_model ?? config.roles[roleId].model,
    harness: override?.harness ?? member.harness ?? config.roles[roleId].harness,
    resources: override?.resources ?? member.resources ?? project.default_resources ?? config.roles[roleId].resources,
  };
}

function openOverride(projectId, roleId, chatId, onClose) {
  const config = data.config;
  const { projects, models, resources, roles } = config;
  const chat = config.chats[chatId];
  const member = chat ? chat.overrides?.[roleId] ?? {} : projects[projectId].members[roleId];
  const inherited = effectiveMember(config, projectId, roleId, chat);
  const fields = [
    label("模型", select("model", names(models), member.model, "继承默认配置")),
    label("Harness", memberHarnessChoice(config, member.harness, chat ? "继承项目成员或角色配置" : "继承角色配置")),
    label("资源来源", select("override", [["false", "继承默认资源"], ["true", "单独选择资源"]], String(member.resources != null))),
    checks("resources", names(resources), member.resources ?? inherited.resources, "绑定资源"),
  ];
  if (chat) fields.unshift(label("群昵称", control("nickname", chat.nicknames?.[roleId], false, false)));
  edit(roles[roleId].name + (chat ? " · 群成员配置" : " · 项目配置"), fields, (next, form) => {
    const value = {
      model: form.get("model") || null,
      harness: form.get("harness") || null,
      resources: form.get("override") === "true" ? form.getAll("resources") : null,
    };
    if (chat) {
      const target = next.chats[chatId];
      (target.overrides ??= {})[roleId] = value;
      const nicknames = target.nicknames ??= {};
      const name = form.get("nickname").trim();
      if (name) nicknames[roleId] = name;
      else delete nicknames[roleId];
    } else next.projects[projectId].members[roleId] = value;
  }, onClose, onClose);
}

function addProjectMembers(projectId, onSaved) {
  const config = data.config;
  const memberIds = Object.keys(config.projects[projectId].members);
  edit("添加项目成员", [checks("members", names(config.roles), memberIds, "本地角色")], (next, form) => {
    const members = next.projects[projectId].members;
    for (const id of form.getAll("members")) members[id] ??= {};
  }, onSaved);
}

function chatFields(config, projectId, item) {
  const creating = !item.members;
  const ids = item.members ?? Object.keys(config.projects[projectId].members);
  const members = ids.map((id) => [id, chatMemberName(config, item, id)]);
  return [
    label("群聊名称", control("name", item.name)),
    label("群聊模式", select("mode", [["coordinator", "主控调度"]], item.mode)),
    ...(creating ? [checks("members", members, ids, "群成员")] : []),
    label("主控角色", select("coordinator", members, item.coordinator)),
    label("默认输出可见性", select("visibility", Object.entries(visibility), item.visibility)),
  ];
}

function chatFromForm(form, project, initial = {}) {
  return {
    ...initial,
    name: form.get("name"),
    mode: form.get("mode"),
    coordinator: form.get("coordinator"),
    visibility: form.get("visibility"),
    project,
    members: initial.members ?? form.getAll("members"),
  };
}

function openChat(projectId) {
  const config = data.config;
  if (!Object.keys(config.projects[projectId].members).length) {
    addProjectMembers(projectId, () => {
      if (Object.keys(data.config.projects[projectId].members).length) openChat(projectId);
    });
    return;
  }
  const entryId = crypto.randomUUID();
  edit("新建群聊", chatFields(config, projectId, {}), (next, form) => {
    next.chats[entryId] = chatFromForm(form, projectId);
  }, () => navigate("chat", entryId));
}

function navigate(next, id) {
  if (page !== next || selected !== id) {
    chatPanel = "members";
    chatPanelOpen = undefined;
    chatSettingsForm = undefined;
    selectedTaskBatch = "";
  }
  page = next;
  selected = id;
  if (Object.hasOwn(managementSections, next)) managementPage = next;
  if (next === "project") expandedProjects.add(id);
  if (next === "chat") expandedProjects.add(data.config.chats[id].project);
  problem(null);
  render();
}

function heading(title, ...actions) {
  const label = node("h1");
  const name = node("span", title, "page-title");
  name.title = title;
  label.append(name);
  const tools = node("div", null, "header-actions");
  tools.append(...actions);
  byId("header").replaceChildren(label, tools);
}

function emptyState(title, description, action) {
  const box = node("div", null, "empty-state");
  box.append(node("div", "✦", "empty-mark"), node("h2", title), node("p", description));
  if (action) box.append(action);
  return box;
}

function tile(symbol, title, description, action) {
  const item = action ? button(null, action, "tile") : node("div", null, "tile");
  const body = node("span", null, "tile-text");
  body.append(node("strong", title));
  if (description) body.append(node("small", description));
  item.append(node("span", symbol, "tile-icon"), body);
  if (action) item.append(node("span", "›", "tile-arrow"));
  return item;
}

function managedTile(type, id, item, symbol, description) {
  const card = node("div", null, "managed-tile");
  const editCard = tile(symbol, item.name, description, () => openEntry(type, id));
  const remove = button("×", async () => {
    if (saving || !window.confirm("删除「" + item.name + "」？")) return;
    saving = true;
    try {
      const config = structuredClone(data.config);
      delete config[type][id];
      await saveConfiguration(config);
      render();
    } catch (error) {
      problem("无法删除，请先解除使用中的绑定。 " + error);
    } finally {
      saving = false;
    }
  }, "tile-remove");
  remove.setAttribute("aria-label", "删除 " + item.name);
  card.append(editCard, remove);
  return card;
}

function managementNavigation() {
  const navigation = node("nav", null, "management-nav");
  navigation.setAttribute("aria-label", "工作区管理分栏");
  for (const [section, title] of Object.entries(managementSections)) {
    const link = menuLink(title, () => {
      navigate(section);
      byId(link.id).focus({ preventScroll: true });
    }, page === section);
    link.id = "management-" + section;
    navigation.append(link);
  }
  return navigation;
}

function renderResources(config, content) {
  const category = resourceSection;
  const harnesses = category === "harness";
  const title = resourceSections[category];
  const entryLabel = category === "knowledge" ? "知识条目" : harnesses ? "Harness 配置" : title;
  const actions = [];
  if (["skill", "mcp"].includes(category)) {
    actions.push(button("发现本机资源", () => openLocalResources(category, true)),
      button("本地导入", () => openLocalResources(category, false)));
  }
  actions.push(button("＋ 新建 " + entryLabel, () => openEntry(harnesses ? "harnesses" : "resources"), "primary"));
  heading("工作区管理", ...actions);

  const navigation = node("nav", null, "resource-nav");
  navigation.setAttribute("aria-label", "资源类型");
  for (const [key, label] of Object.entries(resourceSections)) {
    const link = button(label, () => {
      resourceSection = key;
      render();
      byId(link.id).focus({ preventScroll: true });
    });
    link.id = "resource-section-" + key;
    if (key === category) link.setAttribute("aria-current", "page");
    navigation.append(link);
  }
  content.append(navigation);

  const cards = node("div", null, "tile-grid");
  if (harnesses) {
    cards.append(tile("◇", defaultHarness.name, "默认 · " + defaultHarness.profile));
    for (const [engine, name, provider] of [
      ["pi", "Pi Coding Agent", "deepseek-official"],
      ["claude_code", "Claude Code", "anthropic"],
    ]) {
      cards.append(tile("◇", name, "配置模型", () => openEntry("models", undefined, {
        initial: { engine, provider },
      })));
    }
    for (const [id, item] of Object.entries(config.harnesses)) {
      cards.append(managedTile("harnesses", id, item, "◇", item.profile));
    }
  } else {
    const symbols = { skill: "✦", mcp: "◇", knowledge: "▤" };
    for (const [id, item] of Object.entries(config.resources)) {
      if (item.kind === category) cards.append(managedTile("resources", id, item, symbols[category]));
    }
  }
  if (cards.childElementCount) content.append(cards);
  else content.append(emptyState("还没有" + entryLabel, "新建后可在角色的「绑定资源」中使用。"));
}

function openLocalResources(initialKind, discover, onExit) {
  const kind = select("kind", [["skill", "Skill"], ["mcp", "MCP"]], initialKind);
  const path = control("path", "", false, false);
  path.placeholder = "可直接粘贴文件绝对路径";
  const result = node("div");
  const feedback = node("p", null, "muted");
  feedback.setAttribute("role", "status");
  let candidates = [];
  let generation = 0;
  const load = async (operation) => {
    const request = ++generation;
    candidates = [];
    result.replaceChildren();
    feedback.textContent = "正在读取资源…";
    try {
      const values = await operation();
      if (request !== generation || !result.isConnected) return;
      if (values == null) { feedback.textContent = ""; return; }
      candidates = values.filter((resource) => !Object.values(data.config.resources).some((existing) =>
        existing.kind === resource.kind && existing.name === resource.name && existing.content === resource.content));
      const entries = candidates.map((item, index) => [String(index), item.name]);
      result.replaceChildren(checks("imports", entries, [], "可导入资源"));
      feedback.textContent = entries.length ? "发现 " + entries.length + " 项资源" : "暂无可新增的资源";
    } catch (error) {
      if (request === generation) feedback.textContent = String(error);
    }
  };
  const scan = () => load(() => invoke("discover_resources", { kind: kind.value }));
  const fromPath = () => load(() => invoke("parse_local_resource", { kind: kind.value, name: path.value.trim(), text: null }));
  kind.onchange = () => {
    if (discover) void scan();
    else { generation += 1; candidates = []; result.replaceChildren(); feedback.textContent = ""; }
  };
  const controls = discover ? [button("重新扫描", scan)] : [button("选择文件…", () => load(() =>
    invoke("pick_local_resource", { kind: kind.value }))), label("文件绝对路径", path),
    button("读取文件", fromPath)];
  const all = button("全选", () => {
    for (const choice of result.querySelectorAll("input[type=checkbox]")) choice.checked = true;
  });
  edit(discover ? "发现本机资源" : "本地导入资源", [label("资源类型", kind), ...controls, feedback, all, result], (next, form) => {
    const items = form.getAll("imports").map((index) => candidates[Number(index)]).filter(Boolean);
    if (!items.length) throw Error("请选择要导入的资源");
    for (const item of items) next.resources[crypto.randomUUID()] = item;
  }, onExit, onExit);
  kind.onchange();
}

function renderProject(project, config) {
  const projectId = selected;
  const hasMembers = Object.keys(project.members).length > 0;
  heading(project.name, button("项目设置", () => openEntry("projects", projectId)));
  const content = byId("content");
  const layout = node("div", null, "project-layout");
  const rooms = node("section", null, "collection");
  rooms.append(node("h2", "继续协作"));
  const chats = Object.entries(config.chats).filter(([, chat]) => chat.project === projectId);
  const projectRooms = new Map(chats);
  const lastTurn = data.turns.findLast((turn) => projectRooms.has(turn.chat));
  const chatId = lastTurn?.chat ?? chats[0]?.[0];
  if (chatId) {
    const chat = projectRooms.get(chatId);
    rooms.append(tile("#", chat.name, "主控 · " + chatMemberName(config, chat, chat.coordinator), () => navigate("chat", chatId)));
  }
  if (!chats.length) rooms.append(emptyState("还没有群聊", hasMembers ? "选择群成员和主控，开始协作。" : "添加项目成员后即可创建群聊。",
    hasMembers ? button("新建群聊", () => openChat(projectId)) : button("添加成员", () => addProjectMembers(projectId))));
  const members = node("section", null, "collection members");
  members.append(node("h2", "项目成员"));
  for (const [id, member] of Object.entries(project.members)) {
    const role = config.roles[id];
    members.append(tile(role.name.slice(0, 1), role.name, config.models[effectiveMember(config, projectId, id).model].name, () => openOverride(projectId, id)));
  }
  if (!hasMembers) members.append(node("p", "还没有项目成员", "muted"));
  layout.append(rooms, members);
  layout.append(projectTaskPanel(project, projectId, chats));
  content.append(layout);
}

function projectTaskPanel(project, projectId, chats) {
  const panel = node("section", null, "collection project-tasks");
  const header = node("div", null, "project-task-header");
  const configure = (id) => {
    const job = project.jobs?.[id] ?? {};
    const taskId = id ?? crypto.randomUUID();
    const time = control("daily_time", job.daily_time, false, false);
    time.type = "time";
    edit(id ? "编辑项目任务" : "新建项目任务", [
      label("名称", control("name", job.name)),
      label("执行群聊", select("chat", chats.map(([key, chat]) => [key, chat.name]), job.chat)),
      label("任务原文", control("input", job.input, true)),
      label("每天执行时间（留空为手动）", time),
    ], (next, form) => {
      const saved = next.projects[projectId].jobs ??= {};
      saved[taskId] = { ...job, ...Object.fromEntries(form), daily_time: form.get("daily_time") || null };
    });
  };
  const add = button("新建任务", () => configure());
  add.disabled = !chats.length;
  header.append(node("h2", "项目任务"), add);
  panel.append(header);
  for (const [id, job] of Object.entries(project.jobs ?? {})) {
    const row = node("section", null, "project-task");
    const actions = node("div", null, "project-task-header");
    const execute = button("立即运行", async () => {
      execute.disabled = true;
      try {
        const run = await invoke("run_project_task", { projectId, taskId: id });
        await refresh();
        if (run.turn_id) navigate("chat", job.chat);
        else problem(run.message);
      } catch (error) {
        problem(error);
      } finally {
        execute.disabled = false;
      }
    });
    actions.append(button(job.name, () => configure(id), "menu-link"), execute);
    row.append(actions, node("p", job.daily_time ? "每天 " + job.daily_time : "手动运行", "muted"));
    if (job.runs?.length) {
      const records = node("details");
      records.append(node("summary", "运行记录"));
      for (const run of job.runs.slice().reverse()) {
        const label = new Date(run.time).toLocaleString() + " · ";
        if (run.turn_id) records.append(button(label + "查看群聊", () => navigate("chat", job.chat)));
        else records.append(node("p", label + run.message, "muted"));
      }
      row.append(records);
    }
    panel.append(row);
  }
  if (!Object.keys(project.jobs ?? {}).length) panel.append(node("p", "还没有项目任务", "muted"));
  return panel;
}

function usageLine(metrics, phase) {
  const line = node("div", null, "message-usage");
  const elapsed = metrics.elapsed_ms < 1000 ? metrics.elapsed_ms + " ms" : (metrics.elapsed_ms / 1000).toFixed(1) + " s";
  const tokens = metrics.tokens;
  if (phase) line.append(node("span", phase, "usage-phase"));
  line.append(node("span", metrics.model), node("span", elapsed), node("span", tokens
    ? "Token " + tokens.input.toLocaleString() + " 输入 / " + tokens.output.toLocaleString() + " 输出"
    : "Token 未报告"));
  return line;
}

function roleAvatar(speaker, key) {
  const color = Array.from(key).reduce((sum, char) => sum + char.codePointAt(0), 0) % 5;
  const seat = speaker.match(/^\s*(\d+)\s*号/u)?.[1];
  const avatar = node("span", seat ?? Array.from(speaker)[0] ?? "?", "role-avatar avatar-" + color);
  avatar.setAttribute("aria-hidden", "true");
  return avatar;
}

function message(speaker, text, kind, key = speaker, usage = [], plain = false) {
  const row = node("article", null, "message-row message-" + kind);
  const body = node("div", null, "message-body");
  const signature = node("strong", speaker, "message-speaker");
  if (kind === "coordinator" && speaker !== "主控") signature.append(node("span", "主控", "coordinator-badge"));
  body.append(signature, plain ? node("p", text, "message-bubble") : markdown(text, "message-bubble"));
  for (const [phase, metrics] of usage) {
    if (metrics) body.append(usageLine(metrics, phase));
  }
  row.append(roleAvatar(speaker, key), body);
  return row;
}

function coordinatorActivity(speaker, owner, text = "正在回复…", kind = "coordinator") {
  const row = message(speaker, text, kind, owner, [], true);
  const bubble = row.querySelector(".message-bubble");
  const spinner = node("span", null, "dispatch-spinner");
  spinner.setAttribute("aria-hidden", "true");
  bubble.classList.add("message-loading");
  bubble.setAttribute("role", "status");
  bubble.prepend(spinner);
  return row;
}

function setChatPanel(panel, focusId = "chat-details-toggle") {
  chatPanelOpen = Boolean(panel);
  if (panel) chatPanel = panel;
  render();
  byId(focusId)?.focus({ preventScroll: true });
}

function visibleChatPanel() {
  return (chatPanelOpen ?? !compactChat.matches) ? chatPanel : null;
}

function chatMemberPanel(chat, chatId) {
  const panel = node("div", null, "members-panel");
  const members = chat.members.map((id) => ({ id, name: chatMemberName(data.config, chat, id) }));
  members.sort((a, b) => {
    const priority = Number(b.id === chat.coordinator) - Number(a.id === chat.coordinator);
    if (priority) return priority;
    return a.name.localeCompare(b.name, "zh-CN", { numeric: true });
  });
  const list = node("ul", null, "member-list");
  for (const { id, name } of members) {
    const item = node("li", null, "member-tile");
    const portrait = node("div", null, "member-portrait");
    portrait.append(roleAvatar(name, id));
    if (id === chat.coordinator) portrait.append(node("span", "主控", "coordinator-badge"));
    const nameLabel = node("span", name, "member-name");
    nameLabel.title = name;
    const choose = button(null, () => openChatMember(chatId, id), "member-choose");
    choose.id = "chat-member-" + id;
    choose.setAttribute("aria-label", "查看 " + name + " 的配置");
    choose.setAttribute("aria-haspopup", "dialog");
    choose.append(portrait, nameLabel);
    item.append(choose);
    list.append(item);
  }
  const header = node("div", null, "member-list-header");
  header.append(node("p", members.length + " 位成员", "member-count"));
  const available = Object.keys(data.config.projects[chat.project].members)
    .filter((id) => !chat.members.includes(id))
    .map((id) => [id, data.config.roles[id].name]);
  if (available.length) {
    header.append(button("添加成员", () => {
      edit("添加群成员", [checks("members", available, [], "项目成员")], (next, form) => {
        const chosen = form.getAll("members");
        if (!chosen.length) throw Error("请至少选择一位成员");
        const target = next.chats[chatId];
        target.members = [...new Set([...target.members, ...chosen])];
      }, () => { chatSettingsForm = undefined; });
    }));
  }
  panel.append(header, list);
  return panel;
}

function openChatMember(chatId, id) {
  const config = data.config;
  const chat = config.chats[chatId];
  if (page !== "chat" || selected !== chatId || !chat?.members.includes(id)) return;
  const dialog = byId("chat-member-dialog");
  const role = config.roles[id];
  const name = chatMemberName(config, chat, id);
  const coordinator = id === chat.coordinator;
  const effective = effectiveMember(config, chat.project, id, chat);
  const model = config.models[effective.model];

  const header = node("header", null, "member-dialog-header");
  const identity = node("div", null, "member-dialog-identity");
  const title = node("h2", name);
  title.id = "chat-member-title";
  identity.append(title);
  if (coordinator || name !== role.name) {
    identity.append(node("p", [coordinator ? "主控" : "", name !== role.name ? role.name : ""].filter(Boolean).join(" · "), "muted"));
  }
  const close = button("×", () => dialog.close(), "icon-button");
  close.setAttribute("aria-label", "关闭成员详情");
  close.autofocus = true;
  header.append(roleAvatar(name, id), identity, close);

  const details = node("dl", null, "member-dialog-details");
  details.append(node("dt", "职责"), node("dd", role.description || "未填写"),
    node("dt", "模型"), node("dd", model?.name ?? "未配置"),
    node("dt", "Harness"), node("dd", harnessName(config, model, effective.harness) ?? "未配置"),
    node("dt", "绑定资源"));
  const resources = node("dd");
  const list = node("ul", null, "member-dialog-resources");
  for (const key of effective.resources) {
    const item = config.resources[key];
    if (item) list.append(node("li", kinds[item.kind] + " · " + item.name));
  }
  resources.append(list.childElementCount ? list : node("span", "未绑定资源", "muted"));
  details.append(resources);
  const feedback = node("p", null, "member-dialog-error test-error");
  feedback.setAttribute("role", "alert");
  feedback.hidden = true;
  const footer = node("footer", null, "member-dialog-actions");
  const editMember = button("编辑群成员", () => {
    dialog.close();
    openOverride(chat.project, id, chatId, () => openChatMember(chatId, id));
  }, "primary");
  if (!coordinator) {
    const remove = button("移出群聊", async () => {
      if (saving || !window.confirm("移出 " + name + "？群聊历史会保留。")) return;
      saving = true;
      close.disabled = editMember.disabled = remove.disabled = true;
      feedback.hidden = true;
      try {
        const next = structuredClone(data.config);
        const target = next.chats[chatId];
        target.members = target.members.filter((member) => member !== id);
        delete (target.nicknames ?? {})[id];
        delete (target.overrides ?? {})[id];
        await saveConfiguration(next);
        dialog.close();
        chatSettingsForm = undefined;
        render();
        byId("chat-detail-members")?.focus({ preventScroll: true });
      } catch (error) {
        feedback.textContent = String(error);
        feedback.hidden = false;
      } finally {
        saving = false;
        close.disabled = editMember.disabled = remove.disabled = false;
      }
    }, "member-dialog-remove");
    footer.append(remove);
  }
  footer.append(editMember);
  dialog.oncancel = (event) => { if (saving) event.preventDefault(); };
  dialog.replaceChildren(header, details, feedback, footer);
  byId("chat-member-" + id)?.focus({ preventScroll: true });
  dialog.showModal();
}

function tasksByBatch(tasks) {
  const batches = new Map();
  for (const task of tasks) {
    if (!batches.has(task.batch)) batches.set(task.batch, []);
    batches.get(task.batch).push(task);
  }
  return batches;
}

function appendTaskAssignment(container, task) {
  container.append(node("p", task.instruction));
  if (task.excerpts.length) {
    container.append(node("strong", "原文引用"), ...task.excerpts.map((text) => node("p", text)));
  }
}

function chatDispatchDetails(turn, batchNumber, batch) {
  const details = node("details", null, "message-dispatch-details");
  const summary = node("summary", "查看委派 · " + batch.length + " 项");
  summary.id = "chat-dispatch-" + turn.id + "-" + batchNumber;
  details.dataset.task = summary.id;
  const assignments = node("ul", null, "message-assignments");
  for (const task of batch) {
    const item = node("li");
    item.append(node("strong", "发给 " + turn.bindings[task.role].role.name));
    appendTaskAssignment(item, task);
    if (task.visibility !== "group") {
      if (task.result) item.append(node("strong", "任务结果"), markdown(task.result));
      appendExecution(item, task.metrics, turn.id, "dispatch-" + task.id);
    }
    assignments.append(item);
  }
  details.append(summary, assignments);
  return details;
}

function artifactButton(turnId, artifact) {
  const openSystem = async () => {
    try { await invoke("open_artifact", { turnId, artifactId: artifact.id }); }
    catch (error) { problem(error); }
  };
  if (!["md", "txt"].includes(artifact.extension)) return button(artifact.name + " · 系统打开", openSystem);
  return button(artifact.name, () => {
    const dialog = byId("artifact-dialog");
    const heading = node("div", null, "drawer-title");
    const title = node("h2", artifact.name);
    title.id = "artifact-dialog-title";
    heading.append(title, button("×", () => dialog.close(), "icon-button"));
    const body = node("div", null, "market-dialog-body");
    body.append(artifact.extension === "md" ? markdown(artifact.content) : node("pre", artifact.content, "market-preview"));
    const footer = node("footer");
    footer.append(button("用系统应用打开", openSystem));
    dialog.replaceChildren(heading, body, footer);
    dialog.showModal();
  });
}

function appendExecution(parent, metrics, turnId, key) {
  const execution = metrics?.execution;
  if (!execution) return;
  const details = node("details", null, "execution-details");
  details.dataset.task = "execution-" + key;
  details.append(node("summary", "执行详情"), node("strong", "发送给模型的任务与上下文"),
    node("pre", execution.request, "execution-request"));
  if (execution.resources.length) details.append(node("strong", "可用资源"), node("p", execution.resources.join("、")));
  if (execution.tools.length) {
    details.append(node("strong", "工具调用"), ...execution.tools.map((tool) => node("p", tool.name + " · " + tool.status)));
  }
  if (execution.artifacts.length) details.append(node("strong", "产出文件"),
    ...execution.artifacts.map((artifact) => artifactButton(turnId, artifact)));
  parent.append(details);
}

function chatArtifactsPanel(turns) {
  const panel = node("div", null, "tasks-panel");
  for (const turn of turns.slice().reverse()) {
    for (const task of turn.tasks.filter((task) => task.visibility === "group").reverse()) {
      for (const artifact of task.metrics?.execution?.artifacts ?? []) {
        const row = node("div", null, "project-task");
        row.append(node("p", turn.bindings[task.role]?.role.name ?? "群成员", "muted"), artifactButton(turn.id, artifact));
        panel.append(row);
      }
    }
  }
  if (!panel.childElementCount) panel.append(node("p", "暂无群内可见的产出文件", "muted"));
  return panel;
}

function taskNode(turn, task) {
  const role = turn.bindings[task.role].role.name;
  const details = node("details", null, "task-node");
  details.dataset.task = task.id;
  details.dataset.status = task.status;
  const summary = node("summary", null, "task-node-heading");
  const identity = node("span", null, "task-node-identity");
  identity.append(node("span", role, "task-node-name"), node("span", visibility[task.visibility], "task-node-caption"));
  const status = node("span", null, "task-node-status");
  if (task.status === "running") {
    const spinner = node("span", null, "dispatch-spinner");
    spinner.setAttribute("aria-hidden", "true");
    status.append(spinner);
  }
  status.append(statuses[task.status]);
  summary.append(roleAvatar(role, task.role), identity, status);
  const info = node("div", null, "task-node-details");
  info.append(node("strong", "任务说明"));
  appendTaskAssignment(info, task);
  if (task.result) info.append(node("strong", "任务结果"), node("p", task.result));
  if (task.metrics) info.append(usageLine(task.metrics));
  if (task.status === "completed") {
    const nextVisibility = task.visibility === "group" ? "coordinator" : "group";
    info.append(button("改为" + visibility[nextVisibility], async () => {
      try {
        await invoke("share_output", { turnId: turn.id, taskId: task.id, visibility: nextVisibility });
        await refresh();
      } catch (error) {
        problem(error);
      }
    }));
  }
  details.append(summary, info);
  return details;
}

const schedulePhases = {
  planning: "主控正在制定完整计划",
  dispatching: "主控正在安排下一批任务",
  executing: "角色正在执行",
  summarizing: "主控正在汇总结果",
  blocked: "等待补充材料",
};

function topologyPanel(turn, expanded = false) {
  const nodes = turn.topology ?? [];
  if (!nodes.length) return null;
  const byNode = new Map(nodes.map((entry) => [entry.id, entry]));
  const tasks = new Map(turn.tasks.filter((task) => task.node_id).map((task) => [task.node_id, task]));
  const stateOf = (entry) => {
    const task = tasks.get(entry.id);
    if (task) return { status: task.status, label: statuses[task.status] };
    if (turn.status !== "running") return { status: "waiting", label: "未派发" };
    if (entry.depends_on.every((id) => tasks.get(id)?.status === "completed"))
      return { status: "ready", label: "待派发" };
    return { status: "waiting", label: "等待前置任务" };
  };
  const depth = new Map();
  const level = (entry) => {
    if (!depth.has(entry.id)) {
      depth.set(entry.id, entry.depends_on.reduce((value, id) => Math.max(value, level(byNode.get(id)) + 1), 0));
    }
    return depth.get(entry.id);
  };
  const columns = new Map();
  const points = new Map();
  for (const entry of nodes) {
    const column = level(entry);
    const row = columns.get(column) ?? 0;
    points.set(entry.id, { x: 8 + column * 181, y: 8 + row * 73 });
    columns.set(column, row + 1);
  }
  const width = 10 + columns.size * 181;
  const height = 10 + Math.max(...columns.values()) * 73;
  const viewId = turn.id + (expanded ? ":full" : "");
  const view = topologyViews.get(viewId) ?? { zoom: 1, x: 0, y: 0 };
  topologyViews.set(viewId, view);
  const details = node("section", null, "topology");
  const heading = node("div", null, "topology-heading");
  heading.append(node("h3", "任务拓扑"), node("span", nodes.length + " 个节点", "muted"));
  if (!expanded) {
    const open = button("展开", () => openTopologyDialog(turn.id));
    open.id = "chat-topology-expand";
    heading.append(open);
  }
  const counts = {};
  for (const entry of nodes) {
    const { status } = stateOf(entry);
    counts[status] = (counts[status] ?? 0) + 1;
  }
  const progress = node("progress");
  progress.max = nodes.length;
  progress.value = counts.completed ?? 0;
  progress.setAttribute("aria-label", "已完成节点");
  const progressText = node("p", [
    "已完成 " + progress.value + " / " + nodes.length,
    ...[["running", "进行中"], ["ready", "待派发"], ["waiting", "等待"], ["failed", "失败"], ["stopped", "停止"]]
      .filter(([key]) => counts[key]).map(([key, label]) => label + " " + counts[key]),
  ].join(" · "), "topology-progress-text");
  details.append(heading, progressText, progress);
  const tools = node("div", null, "topology-tools");
  const viewport = node("div", null, "topology-viewport");
  const drawing = node("div", null, "topology-drawing");
  drawing.style.width = width + "px";
  drawing.style.height = height + "px";
  const svgNS = "http://www.w3.org/2000/svg";
  const edges = document.createElementNS(svgNS, "svg");
  edges.setAttribute("width", width);
  edges.setAttribute("height", height);
  edges.setAttribute("aria-hidden", "true");
  const info = node("div", null, "topology-info");
  for (const entry of nodes) {
    const point = points.get(entry.id);
    for (const dependency of entry.depends_on) {
      const prior = points.get(dependency);
      const edge = document.createElementNS(svgNS, "path");
      const elbow = point.x - 14;
      edge.setAttribute("d", "M" + (prior.x + 145) + " " + (prior.y + 27) +
        " H" + elbow + " V" + (point.y + 27) + " H" + point.x);
      edges.append(edge);
    }
    const task = tasks.get(entry.id);
    const { status, label } = stateOf(entry);
    const role = turn.bindings[entry.role]?.role.name ?? "群成员";
    const display = () => {
      view.selected = entry.id;
      info.replaceChildren(node("strong", entry.title), node("p", role + " · " + label));
      if (entry.depends_on.length) info.append(node("p", "前置任务：" + entry.depends_on.map((id) => byNode.get(id).title).join("、")));
      if (task?.instruction) info.append(node("p", task.instruction));
      if (task?.result) info.append(node("p", task.result));
    };
    const item = button(null, display, "topology-node");
    item.style.left = point.x + "px";
    item.style.top = point.y + "px";
    item.id = "chat-topology-" + viewId + "-" + entry.id;
    item.title = entry.title;
    item.dataset.status = status;
    const caption = node("span", null, "topology-caption");
    if (status === "running") {
      const spinner = node("span", null, "dispatch-spinner");
      spinner.setAttribute("aria-hidden", "true");
      caption.append(spinner);
    }
    caption.append(node("span", role + " · " + label));
    item.append(node("strong", entry.title), caption);
    drawing.append(item);
    if (view.selected === entry.id) display();
  }
  drawing.prepend(edges);
  const zoom = (value) => {
    view.zoom = Math.max(0.25, Math.min(1.6, value));
    drawing.style.zoom = String(view.zoom);
  };
  tools.append(button("−", () => zoom(view.zoom - 0.15)),
    button("适应窗口", () => zoom(viewport.clientWidth / width)),
    button("＋", () => zoom(view.zoom + 0.15)));
  zoom(view.zoom);
  viewport.append(drawing);
  details.append(tools, viewport, info);
  viewport.onscroll = () => {
    if (viewport.isConnected) { view.x = viewport.scrollLeft; view.y = viewport.scrollTop; }
  };
  requestAnimationFrame(() => { if (viewport.isConnected) viewport.scrollTo(view.x, view.y); });
  if (turn.topology_log?.length) {
    const log = node("div", null, "topology-log");
    log.append(node("strong", "计划记录"), ...turn.topology_log.slice(-(expanded ? 64 : 3)).reverse().map((entry) => node("p", entry)));
    details.append(log);
  }
  return details;
}

function openTopologyDialog(turnId) {
  expandedTopology = turnId;
  const dialog = byId("topology-dialog");
  renderTopologyDialog();
  dialog.showModal();
}

function renderTopologyDialog() {
  const dialog = byId("topology-dialog");
  const turn = data.turns.find((entry) => entry.id === expandedTopology && entry.chat === selected);
  if (!turn || page !== "chat") {
    if (dialog.open) dialog.close();
    return;
  }
  const focused = dialog.contains(document.activeElement) ? document.activeElement.id : "";
  const title = node("h2", "完整任务计划");
  title.id = "topology-dialog-title";
  const close = button("×", () => dialog.close(), "icon-button");
  close.id = "chat-topology-close";
  close.autofocus = true;
  close.setAttribute("aria-label", "关闭任务计划");
  const header = node("header", null, "drawer-title");
  header.append(title, close);
  const body = node("div", null, "topology-dialog-body");
  body.append(topologyPanel(turn, true));
  dialog.replaceChildren(header, body);
  byId(focused)?.focus({ preventScroll: true });
}

function chatTasksPanel(turns, activeTurn, chat, coordinator) {
  const panel = node("div", null, "tasks-panel");
  panel.id = "chat-tasks";

  const batches = turns.flatMap((turn, index) => Array.from(tasksByBatch(turn.tasks),
    ([batch, tasks]) => ({ turn, batch, tasks, index, key: turn.id + ":" + batch })));
  const latest = batches.at(-1);
  const viewed = batches.find((entry) => entry.key === selectedTaskBatch);
  const liveTurn = activeTurn ?? turns.at(-1);
  const current = viewed ?? (latest?.turn === liveTurn ? latest : undefined);
  const activeView = activeTurn && (!viewed || viewed === latest && viewed.turn === activeTurn);
  if (batches.length) {
    const options = [["", activeTurn ? "实时进度" : "最新批次"], ...batches.slice().reverse().map((entry) => [
      entry.key, (turns.length > 1 ? "第 " + (entry.index + 1) + " 轮 · " : "") +
        (entry.batch ? "第 " + entry.batch + " 批" : "派发记录"),
    ])];
    const picker = select("task-batch", options, viewed?.key ?? "");
    picker.id = "task-batch";
    picker.setAttribute("aria-label", "查看任务批次");
    picker.onchange = () => {
      selectedTaskBatch = picker.value;
      render();
      byId("chat-tasks").scrollTop = 0;
      byId("task-batch").focus({ preventScroll: true });
    };
    const header = node("div", null, "dispatch-heading");
    header.append(picker);
    panel.append(header);
  }
  const planTurn = viewed?.turn ?? liveTurn;
  const topology = topologyPanel(planTurn ?? {});
  if (topology) panel.append(topology);

  const owner = planTurn?.original_coordinator ?? chat.coordinator;
  const host = planTurn?.bindings[owner]?.role.name ?? coordinator;
  const root = node("div", null, "dispatch-root");
  const rootLabel = node("div", null, "dispatch-root-label");
  rootLabel.append(node("strong", host), node("span", "主控", "task-node-caption"));
  const state = node("span", null, "dispatch-root-state");
  if (activeView) {
    const spinner = node("span", null, "dispatch-spinner");
    spinner.setAttribute("aria-hidden", "true");
    state.append(spinner, schedulePhases[activeTurn.schedule_phase] ?? (waiting ? "角色正在执行" : "正在制定计划"));
  } else if (planTurn?.schedule_phase === "blocked") {
    state.append(schedulePhases.blocked);
  } else if (current?.batch) {
    state.append("第 " + current.batch + " 批");
  }
  root.append(roleAvatar(host, owner), rootLabel, state);
  panel.append(root);

  if (current) {
    const branches = node("ul", null, "dispatch-branches");
    branches.setAttribute("aria-label", "主控派发的任务");
    for (const task of current.tasks) {
      const branch = node("li", null, "dispatch-branch");
      branch.dataset.status = task.status;
      branch.append(taskNode(current.turn, task));
      branches.append(branch);
    }
    panel.append(branches);
  } else if (!activeView) {
    panel.append(node("p", "暂无派发记录", "dispatch-empty"));
  }
  return panel;
}

function chatSettingsPanel(chat, chatId) {
  if (chatSettingsForm) return chatSettingsForm;
  const form = node("form", null, "chat-settings-form");
  const scroll = node("div", null, "chat-settings-fields");
  scroll.append(...chatFields(data.config, chat.project, chat));
  for (const [index, field] of [...scroll.querySelectorAll("input, select")].entries()) {
    field.id = "chat-settings-field-" + index;
  }
  const submit = node("button", "保存设置", "primary");
  submit.id = "chat-settings-save";
  const feedback = node("p", null, "chat-settings-feedback");
  feedback.setAttribute("aria-live", "polite");
  const actions = node("div", null, "chat-settings-actions");
  actions.append(feedback, submit);
  const clear = (deleteChat) => async () => {
    if (saving || !window.confirm(deleteChat ? "删除群聊、聊天记录和关联的项目任务？" : "清空聊天记录和产出文件？")) return;
    saving = true;
    try {
      await invoke("clear_chat", { chatId, delete: deleteChat });
      await refresh();
      if (deleteChat) navigate("project", chat.project);
      else feedback.textContent = "已清空";
    } catch (error) {
      feedback.textContent = String(error);
    } finally {
      saving = false;
    }
  };
  const historyActions = node("div", null, "chat-settings-actions");
  historyActions.append(button("清空记录", clear(false)), button("删除群聊", clear(true)));
  scroll.append(historyActions);
  form.append(scroll, actions);
  form.oninput = () => { feedback.textContent = ""; };
  form.onsubmit = async (event) => {
    event.preventDefault();
    if (saving) return;
    saving = true;
    submit.disabled = true;
    feedback.textContent = "";
    const config = structuredClone(data.config);
    config.chats[chatId] = chatFromForm(new FormData(form), chat.project, config.chats[chatId]);
    try {
      await saveConfiguration(config);
      feedback.textContent = "已保存";
      render();
    } catch (error) {
      feedback.textContent = String(error);
    } finally {
      submit.disabled = false;
      saving = false;
    }
  };
  chatSettingsForm = form;
  return form;
}

function chatDetailsPanel(type, chat, chatId, turns, activeTurn, coordinator) {
  const panel = node("aside", null, "chat-details");
  panel.id = "chat-details";
  panel.setAttribute("aria-labelledby", "chat-details-title");
  const heading = node("div", null, "chat-details-heading");
  const title = node("h2", "群聊详情");
  title.id = "chat-details-title";
  const close = button("×", () => setChatPanel(null), "panel-close");
  close.id = "chat-details-close";
  close.title = "关闭群聊详情";
  close.setAttribute("aria-label", close.title);
  heading.append(title, close);
  const navigation = node("div", null, "chat-detail-tabs");
  navigation.setAttribute("role", "group");
  navigation.setAttribute("aria-label", "详情内容");
  for (const [key, label] of [["members", "群成员"], ["tasks", "任务"], ["artifacts", "产出文件"], ["settings", "设置"]]) {
    const tab = button(label, () => setChatPanel(key, tab.id));
    tab.id = "chat-detail-" + key;
    tab.setAttribute("aria-pressed", String(type === key));
    navigation.append(tab);
  }
  panel.append(heading, navigation);
  if (type === "members") panel.append(chatMemberPanel(chat, chatId));
  else if (type === "tasks") panel.append(chatTasksPanel(turns.filter((turn) => !turn.direct_role),
    activeTurn?.direct_role ? undefined : activeTurn, chat, coordinator));
  else if (type === "artifacts") panel.append(chatArtifactsPanel(turns));
  else panel.append(chatSettingsPanel(chat, chatId));
  return panel;
}

function renderChat(chat) {
  const chatId = selected;
  const coordinator = chatMemberName(data.config, chat, chat.coordinator);
  const openPanel = visibleChatPanel();
  const toggle = button("群聊详情", () => setChatPanel(openPanel ? null : chatPanel), "chat-details-toggle");
  toggle.id = "chat-details-toggle";
  toggle.setAttribute("aria-expanded", String(Boolean(openPanel)));
  if (openPanel) toggle.setAttribute("aria-controls", "chat-details");
  heading(chat.name, toggle);
  const subtitle = node("span", "主控 · " + coordinator, "chat-subtitle");
  byId("header").querySelector("h1").append(subtitle);
  const content = byId("content");
  const turns = data.turns.filter((turn) => turn.chat === chatId);
  const activeTurn = turns.find((turn) => turn.status === "running");
  const pending = pendingSubmissions.get(chatId);
  const showPending = pending && turns.at(-1)?.id === pending.previousTurnId;
  const layout = node("div", null, "chat-layout");
  if (openPanel) layout.classList.add("with-details");
  const conversation = node("div", null, "conversation");
  conversation.inert = Boolean(openPanel && compactChat.matches);
  const scroll = node("div", null, "message-scroll");
  const messages = node("div", null, "messages");
  if (!turns.length && !showPending) messages.append(emptyState("开始协作", "把任务交给 " + coordinator + "，由主控决定如何分工。"));
  for (const turn of turns) {
    const exchange = node("section", null, "chat-exchange");
    if (turn.direct_role) {
      const role = turn.bindings[turn.direct_role]?.role.name ?? "群成员";
      const task = turn.tasks[0];
      exchange.append(message("你", "@" + role + " " + turn.input, "user"));
      if (turn === activeTurn) {
        exchange.append(coordinatorActivity(role, turn.direct_role, "正在回复…", "role"));
      } else if (turn.status === "completed" && turn.result) {
        const reply = message(role, turn.result, "role", turn.direct_role, [[null, task?.metrics]]);
        appendExecution(reply.querySelector(".message-body"), task?.metrics, turn.id, turn.id);
        exchange.append(reply);
      } else if (turn.result) {
        exchange.append(node("p", turn.result, "chat-status" + (turn.status === "failed" ? " error-status" : "")));
      }
      messages.append(exchange);
      continue;
    }
    exchange.append(message("你", turn.input, "user"));
    for (const supplement of turn.supplements ?? []) exchange.append(message("你", supplement, "user"));
    const owner = turn.original_coordinator ?? chat.coordinator;
    const host = turn.bindings[owner]?.role.name ?? coordinator;
    const hostMessages = new Map((turn.host_messages ?? []).map((entry) => [entry.batch, entry]));
    const batches = tasksByBatch(turn.tasks);
    for (const [batchNumber, batch] of batches) {
      const announcement = hostMessages.get(batchNumber);
      let record;
      if (announcement) {
        record = message(host, announcement.text, "coordinator", owner, [["派发", announcement.metrics]]);
      } else {
        const publicNames = [...new Set(batch.filter((task) => task.visibility === "group")
          .map((task) => turn.bindings[task.role].role.name))];
        const notice = publicNames.length
          ? "已向 " + publicNames.join("、") + " 派发公开任务"
          : batchNumber ? "已派发第 " + batchNumber + " 批私有任务。" : "已派发私有任务。";
        record = message(host, notice, "coordinator", owner);
        record.classList.add("message-dispatch");
      }
      record.querySelector(".message-body").append(chatDispatchDetails(turn, batchNumber, batch));
      appendExecution(record.querySelector(".message-body"), turn.plan_runs?.[batchNumber] ?? announcement?.metrics,
        turn.id, turn.id + "-" + batchNumber);
      exchange.append(record);
      for (const task of batch) {
        if (task.visibility === "group" && task.status === "completed") {
          const role = turn.bindings[task.role].role.name;
          const reply = message(role, task.result, "role", task.role, [[null, task.metrics]]);
          appendExecution(reply.querySelector(".message-body"), task.metrics, turn.id, task.id);
          exchange.append(reply);
        }
      }
    }
    if (turn === activeTurn) {
      const batch = turn.tasks.at(-1)?.batch;
      const current = batches.get(batch) ?? [];
      const waiting = current.some((task) => task.status === "running");
      const done = current.filter((task) => task.status === "completed").length;
      const activity = waiting
        ? "等待角色回复 · 第 " + batch + " 批 · " + done + "/" + current.length
        : schedulePhases[turn.schedule_phase] ?? (batch ? "正在安排下一批任务" : "主控正在制定完整计划");
      exchange.append(coordinatorActivity(host, owner, activity));
    }
    if (turn.topology?.length) {
      const plan = node("div", null, "chat-plan-link");
      plan.append(button("查看任务计划", () => openTopologyDialog(turn.id)));
      exchange.append(plan);
    }
    if (turn.result) {
      const usage = [["派发累计", turn.plan_metrics], ["汇总", turn.summary_metrics]];
      if (turn.status === "failed" || turn.status === "stopped" || turn.schedule_phase === "blocked") {
        const failure = node("div", null, "chat-status" + (turn.status === "failed" ? " error-status" : ""));
        failure.append(node("p", (turn.status === "failed" ? "运行失败 · " : "") + turn.result));
        for (const [phase, metrics] of usage) {
          if (metrics) failure.append(usageLine(metrics, phase));
        }
        if (turn === turns.at(-1) && (turn.topology?.length ||
            turn.tasks.some((task) => task.status === "completed"))) {
          const actions = node("div", null, "chat-recovery");
          const supplement = control("supplement", "", true, false);
          supplement.placeholder = "可选：补充材料后继续";
          supplement.setAttribute("aria-label", "补充材料");
          supplement.value = resumeDrafts.get(turn.id) ?? "";
          supplement.oninput = () => resumeDrafts.set(turn.id, supplement.value);
          failure.append(supplement);
          const resume = async (textOnly) => {
            const buttons = actions.querySelectorAll("button");
            buttons.forEach((item) => { item.disabled = true; });
            try {
              await invoke("resume_turn", { turnId: turn.id, textOnly, supplement: supplement.value.trim() || null });
              resumeDrafts.delete(turn.id);
              await refresh();
            } catch (error) {
              buttons.forEach((item) => { item.disabled = false; });
              problem(error);
            }
          };
          actions.append(button("继续调度", () => resume(null)));
          if (!turn.text_only) actions.append(button("仅发文字继续", () => resume(true)));
          failure.append(actions);
        }
        exchange.append(failure);
      } else {
        const summary = message(host, turn.result, "coordinator", owner, usage);
        appendExecution(summary.querySelector(".message-body"), turn.summary_metrics, turn.id, "summary-" + turn.id);
        exchange.append(summary);
      }
    }
    messages.append(exchange);
  }
  if (showPending) {
    const exchange = node("section", null, "chat-exchange");
    const name = pending.directRole ? data.config.roles[pending.directRole]?.name : null;
    exchange.append(message("你", name ? "@" + name + " " + pending.input : pending.input, "user"),
      coordinatorActivity(name ?? coordinator, pending.directRole ?? chat.coordinator,
        name ? "正在回复…" : "主控正在制定完整计划", name ? "role" : "coordinator"));
    messages.append(exchange);
  }
  scroll.append(messages);
  const form = node("form", null, "compose");
  const input = control("input", drafts.get(chatId), true);
  const members = chat.members.map((id) => [id, chatMemberName(data.config, chat, id)]);
  const recipient = select("direct_role", members, draftRecipients.get(chatId), "选择群成员");
  recipient.setAttribute("aria-label", "点名角色");
  const mention = button("@", () => {
    recipient.hidden = !recipient.hidden;
    if (!recipient.hidden) recipient.focus();
  }, "compose-mention");
  mention.title = "点名群成员";
  mention.setAttribute("aria-label", mention.title);
  const updateRecipient = () => {
    input.placeholder = "发给 " + (members.find(([id]) => id === recipient.value)?.[1] ?? coordinator) + "…";
  };
  recipient.hidden = !draftRecipients.has(chatId);
  recipient.onchange = () => {
    if (recipient.value) draftRecipients.set(chatId, recipient.value);
    else draftRecipients.delete(chatId);
    if (/^\s*[@＠][^\s@＠]*$/.test(input.value)) {
      input.value = "";
      drafts.delete(chatId);
    }
    updateRecipient();
    updateSubmit();
    input.focus();
  };
  updateRecipient();
  input.setAttribute("aria-label", "任务原文");
  const preview = node("div", null, "compose-preview");
  preview.hidden = true;
  const previewToggle = button("预览", () => {
    preview.hidden = !preview.hidden;
    input.hidden = !preview.hidden;
    previewToggle.setAttribute("aria-pressed", String(!preview.hidden));
    if (preview.hidden) input.focus();
    else preview.replaceChildren(markdown(input.value));
  }, "compose-mention");
  previewToggle.setAttribute("aria-label", "Markdown 预览");
  previewToggle.setAttribute("aria-pressed", "false");
  const submit = node("button", "发送 ↑", "primary");
  const controls = node("div", null, "compose-controls");
  const shortcuts = node("div", null, "compose-options");
  shortcuts.append(node("span", activeTurn || pending
    ? (activeTurn?.direct_role || pending?.directRole ? "回复中…" : "调度中…")
    : "Ctrl + Enter 发送", "muted"));
  const textOnly = node("input");
  textOnly.type = "checkbox";
  textOnly.checked = textOnlyChats.has(chatId);
  if (!activeTurn && !pending) {
    shortcuts.append(mention, recipient, previewToggle);
    const option = node("label", null, "compose-text-mode");
    option.title = "工作角色只回复文字，适合群聊发言和角色扮演";
    option.append(textOnly, "仅文字");
    textOnly.onchange = () => {
      if (textOnly.checked) textOnlyChats.add(chatId);
      else textOnlyChats.delete(chatId);
    };
    shortcuts.append(option);
  }
  controls.append(shortcuts);
  if (activeTurn) {
    const stop = button(activeTurn.direct_role ? "停止回复" : "停止调度", async () => {
      stop.disabled = true;
      try {
        await invoke("stop_turn", { turnId: activeTurn.id });
        await refresh();
      } catch (error) {
        stop.disabled = false;
        problem(error);
      }
    });
    controls.append(stop);
  } else {
    controls.append(submit);
  }
  const updateSubmit = () => { submit.disabled = Boolean(activeTurn || pending) || !input.value.trim(); };
  updateSubmit();
  input.oninput = () => {
    drafts.set(chatId, input.value);
    if (!activeTurn && !pending && /^\s*[@＠]$/.test(input.value)) {
      recipient.hidden = false;
      recipient.focus();
    }
    updateSubmit();
  };
  input.onkeydown = (event) => {
    if (event.key === "Enter" && event.ctrlKey && !event.isComposing && !submit.disabled) {
      event.preventDefault();
      form.requestSubmit();
    }
  };
  form.append(input, preview, controls);
  form.onsubmit = async (event) => {
    event.preventDefault();
    if (submit.disabled) return;
    const sent = input.value;
    const directRole = recipient.value || null;
    pendingSubmissions.set(chatId, { input: sent, directRole, previousTurnId: turns.at(-1)?.id });
    drafts.delete(chatId);
    draftRecipients.delete(chatId);
    problem(null);
    render(true);
    try {
      await invoke("submit", { chatId, input: sent, textOnly: textOnly.checked, directRole });
      await refresh();
    } catch (error) {
      if (!drafts.has(chatId)) drafts.set(chatId, sent);
      if (directRole) draftRecipients.set(chatId, directRole);
      problem(error);
    } finally {
      pendingSubmissions.delete(chatId);
      if (page === "chat" && selected === chatId) render();
    }
  };
  conversation.append(scroll, form);
  layout.append(conversation);
  if (conversation.inert) {
    const backdrop = node("div", null, "chat-panel-backdrop");
    backdrop.setAttribute("aria-hidden", "true");
    backdrop.onclick = () => setChatPanel(null);
    layout.append(backdrop);
  }
  if (openPanel) layout.append(chatDetailsPanel(openPanel, chat, chatId, turns, activeTurn, coordinator));
  content.append(layout);
}

document.addEventListener("keydown", (event) => {
  if (event.key !== "Escape" || event.defaultPrevented || page !== "chat" || document.querySelector("dialog[open]")) return;
  const panel = visibleChatPanel();
  if (!panel) return;
  event.preventDefault();
  setChatPanel(null);
});

function menuLink(title, callback, current) {
  const link = button(title, callback, "menu-link");
  if (current) link.setAttribute("aria-current", "page");
  return link;
}

function projectBranch(id, title, rooms, active) {
  const branch = node("div", null, "project-branch");
  const row = node("div", null, "project-row");
  row.classList.toggle("current-project", active);
  const children = node("div", null, "project-rooms");
  children.id = "rooms-" + id;
  const toggle = button(null, () => {
    if (expandedProjects.has(id)) expandedProjects.delete(id);
    else expandedProjects.add(id);
    sync();
  }, "project-toggle");
  toggle.append(node("span", null, "menu-chevron"));
  toggle.setAttribute("aria-controls", children.id);
  const sync = () => {
    const expanded = expandedProjects.has(id);
    children.hidden = !expanded;
    toggle.setAttribute("aria-expanded", String(expanded));
    toggle.setAttribute("aria-label", (expanded ? "收起" : "展开") + title);
  };
  const projectLink = menuLink(title, () => {
    expandedProjects.add(id);
    sync();
    navigate("project", id);
  }, page === "project" && selected === id);
  projectLink.title = title;
  const add = button("+", () => openChat(id), "small-add project-add");
  add.title = "新建群聊";
  add.setAttribute("aria-label", "在" + title + "中新建群聊");
  row.append(toggle, projectLink, add);
  children.append(...(rooms.length ? rooms.map(([chatId, chat]) =>
    menuLink(chat.name, () => navigate("chat", chatId), selected === chatId)) :
    [node("p", "暂无群聊", "menu-empty")]));
  sync();
  branch.append(row, children);
  return branch;
}

function renderWorkspace(config) {
  const projectId = page === "project" ? selected : config.chats[selected]?.project;
  const projects = names(config.projects);
  const chats = Object.entries(config.chats);
  const key = JSON.stringify([page, selected, projects, chats.map(([id, chat]) => [id, chat.project, chat.name])]);
  if (key === workspaceKey) return;
  workspaceKey = key;
  byId("home").onclick = () => navigate("projects");
  byId("sidebar-new-project").onclick = () => openEntry("projects");

  const roomsByProject = new Map();
  for (const entry of chats) {
    const id = entry[1].project;
    if (!roomsByProject.has(id)) roomsByProject.set(id, []);
    roomsByProject.get(id).push(entry);
  }
  byId("sidebar-project-list").replaceChildren(...(projects.length ?
    projects.map(([id, title]) => projectBranch(id, title, roomsByProject.get(id) ?? [], id === projectId)) :
    [node("p", "暂无项目", "menu-empty")]));

  const management = byId("sidebar-management");
  management.onclick = () => navigate(managementPage);
  if (Object.hasOwn(managementSections, page)) management.setAttribute("aria-current", "page");
  else management.removeAttribute("aria-current");
}

function render(scrollToLatest = false) {
  const config = data.config;
  renderWorkspace(config);

  const content = byId("content");
  const previousScroll = content.querySelector(".message-scroll");
  const sameChat = content.dataset.chat === selected && page === "chat";
  const keepScroll = sameChat && previousScroll && previousScroll.scrollHeight - previousScroll.scrollTop - previousScroll.clientHeight > 60;
  const scrollTop = previousScroll?.scrollTop ?? 0;
  const taskScroll = content.querySelector(".tasks-panel")?.scrollTop ?? 0;
  const memberScroll = sameChat ? content.querySelector(".member-list")?.scrollTop ?? 0 : 0;
  const opened = new Set([...content.querySelectorAll("details[open]")].map((element) => element.dataset.task));
  const composing = sameChat && document.activeElement?.name === "input";
  const selection = composing ? [document.activeElement.selectionStart, document.activeElement.selectionEnd] : null;
  const focusedId = sameChat ? document.activeElement?.id : null;
  content.dataset.chat = page === "chat" ? selected : "";
  content.classList.toggle("chat-content", page === "chat");
  content.replaceChildren();
  const managing = Object.hasOwn(managementSections, page);
  if (managing) content.append(managementNavigation());
  if (page === "chat") {
    renderChat(config.chats[selected]);
    for (const detail of content.querySelectorAll("details")) detail.open = opened.has(detail.dataset.task);
    const scroll = content.querySelector(".message-scroll");
    scroll.scrollTop = keepScroll && !scrollToLatest ? scrollTop : scroll.scrollHeight;
    const taskPanel = content.querySelector(".tasks-panel");
    if (taskPanel) taskPanel.scrollTop = taskScroll;
    const memberList = content.querySelector(".member-list");
    if (memberList) memberList.scrollTop = memberScroll;
    if (composing) {
      const input = content.querySelector("textarea");
      input.focus({ preventScroll: true });
      input.setSelectionRange(...selection);
    } else if (focusedId?.startsWith("chat-") || focusedId === "task-batch") {
      byId(focusedId)?.focus({ preventScroll: true });
    }
    if (byId("topology-dialog").open) renderTopologyDialog();
  } else if (page === "project") {
    renderProject(config.projects[selected], config);
  } else if (page === "resources") {
    renderResources(config, content);
  } else if (page === "market") {
    renderMarket(config, content);
  } else {
    const title = managing ? "工作区管理" : sections[page];
    const createLabel = { roles: "角色", models: "模型", projects: "项目" }[page];
    const create = button("＋ 新建" + createLabel, () => openEntry(page), "primary");
    heading(title, create);
    const cards = node("div", null, "tile-grid");
    for (const [id, item] of Object.entries(config[page])) {
      const detail = page === "projects" ? Object.keys(item.members).length + " 位成员" :
        item.description ?? kinds[item.kind] ?? item.model ?? item.profile;
      cards.append(page === "projects" ? tile("▰", item.name, detail, () => navigate("project", id)) :
        managedTile(page, id, item, navSymbols[page], detail));
    }
    if (cards.childElementCount) {
      content.append(cards);
    } else {
      const descriptions = { projects: "创建项目，邀请角色，在群聊中把任务交给主控。",
        roles: "添加角色的职责、模型和运行配置。",
        models: "选择供应商和模型，并配置认证。" };
      content.append(emptyState("还没有" + sections[page], descriptions[page]));
    }
  }
}

async function refresh() {
  const request = ++snapshotRequest;
  try {
    const next = await invoke("snapshot");
    if (request < appliedSnapshot) return;
    appliedSnapshot = request;
    if (!data || JSON.stringify(next) !== JSON.stringify(data)) {
      data = next;
      if ((page === "chat" && !data.config.chats[selected]) ||
          (page === "project" && !data.config.projects[selected])) page = "projects";
      render();
    }
  } catch (error) {
    problem(error);
  }
}

function stableVersion(value) {
  const match = /^v?(\d+)\.(\d+)\.(\d+)$/.exec(value);
  return match?.slice(1).map(Number);
}

function compareVersions(first, second) {
  for (let index = 0; index < 3; index++) {
    if (first[index] !== second[index]) return first[index] - second[index];
  }
  return 0;
}

window.checkAppUpdate = async () => {
  const dialog = byId("update-dialog");
  if (dialog.open || document.querySelector("dialog[open]")) return;
  const header = node("div", null, "drawer-title");
  const title = node("h2", "检查更新");
  title.id = "update-title";
  header.append(title);
  const body = node("div", null, "market-dialog-body");
  const status = node("p", "正在检查更新…", "muted");
  status.setAttribute("role", "status");
  body.append(status);
  const footer = node("footer", null, "market-dialog-footer");
  const close = button("关闭", () => dialog.close());
  footer.append(close);
  dialog.replaceChildren(header, body, footer);
  dialog.showModal();
  try {
    const result = await invoke("check_update");
    if (!dialog.open) return;
    if (result.mode === "tags") {
      const releases = button("打开发布页", () => invoke("open_releases").catch((error) => {
        status.textContent = String(error);
      }));
      footer.prepend(releases);
      try {
        const response = await fetch("https://api.github.com/repos/" + result.repository + "/tags?per_page=100", {
          credentials: "omit", redirect: "error", signal: AbortSignal.timeout(8000),
        });
        if (!response.ok) throw Error("GitHub 响应 " + response.status);
        const tags = await response.json();
        const latest = tags.map((tag) => stableVersion(tag.name)).filter(Boolean)
          .sort((first, second) => compareVersions(second, first))[0];
        const current = stableVersion(result.current);
        status.textContent = latest && current && compareVersions(latest, current) > 0 ?
          "发现版本 " + latest.join(".") + "。当前版本 " + result.current :
          "当前版本 " + result.current + "，未在最近的 Git 标签中发现更新。";
      } catch (error) {
        status.textContent = "无法读取 Git 标签。" + error.message;
      }
    } else if (result.version) {
      status.textContent = "可更新到 " + result.version + " · 当前 " + result.current;
      if (result.notes) body.append(markdown(result.notes));
      const install = button("下载并安装", async () => {
        install.disabled = true;
        status.textContent = "正在下载并校验签名。当前群聊运行结束后将安装并重启。";
        try {
          await invoke("install_update", { version: result.version });
        } catch (error) {
          status.textContent = String(error);
          install.disabled = false;
        }
      }, "primary");
      footer.append(install);
    } else {
      status.textContent = "当前版本 " + result.current + " 已是最新。";
    }
  } catch (error) {
    status.textContent = String(error);
  }
};

const updateAction = byId("sidebar-update");
if (updateAction) {
  updateAction.hidden = /Macintosh/.test(navigator.userAgent);
  updateAction.onclick = window.checkAppUpdate;
}
refresh();
function refreshProgress() {
  const modal = document.querySelector("dialog[open]");
  if (!saving && (!modal || modal.id === "topology-dialog") && ["chat", "project"].includes(page)) {
    void refresh();
  }
}
window.__TAURI__.event?.listen("chat-progress", ({ payload: chat }) => {
  if (page === "project" || (page === "chat" && selected === chat)) refreshProgress();
}).catch(() => {});
compactChat.addEventListener("change", () => {
  if (data && page === "chat") render();
});
setInterval(refreshProgress, 1200);
