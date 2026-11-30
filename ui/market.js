"use strict";

const marketRepoPreference = "agent-chat-market-repository";
const marketTeamPreference = "agent-chat-market-team-url";
const marketSourcePreference = "agent-chat-market-source";
const marketKinds = { ...kinds, talent: "人才", "talent-group": "人才组" };
const maxMarketPackage = 128 * 1024;
const market = {
  repo: localStorage.getItem(marketRepoPreference) ?? "",
  team: localStorage.getItem(marketTeamPreference) ?? "",
  source: localStorage.getItem(marketSourcePreference) === "team" ? "team" : "github",
  teamToken: "",
  token: "",
  kind: "skill",
  entries: null,
  request: 0,
  loading: false,
  status: "",
  error: false,
};
const marketRepoPattern = /^[a-z\d](?:[a-z\d-]{0,38})\/[a-z\d_.-]{1,100}$/i;
const marketFilePattern = /^([a-f\d]{40})--([a-z\d_-]{1,160})\.json$/i;
const utf8 = new TextEncoder();
const decodeUtf8 = new TextDecoder("utf-8", { fatal: true });

function activeMarket() {
  return market.source === "team"
    ? { address: market.team, token: market.teamToken, source: "team" }
    : { address: market.repo, token: market.token, source: "github" };
}

function sameMarket(source) {
  const current = activeMarket();
  return Object.keys(current).every((key) => current[key] === source[key]);
}

function marketRepo(input) {
  const value = input.trim().replace(/^https:\/\/github\.com\//i, "").replace(/\/$/, "").replace(/\.git$/i, "");
  if (!marketRepoPattern.test(value) || /\/\.{1,2}$/.test(value)) throw Error("请输入 GitHub 仓库地址或 owner/repo");
  return value;
}

function marketBase64(bytes) {
  let binary = "";
  for (let offset = 0; offset < bytes.length; offset += 8192) {
    binary += String.fromCharCode(...bytes.subarray(offset, offset + 8192));
  }
  return btoa(binary);
}

function marketDecodeBase64(value) {
  return Uint8Array.from(atob(value), (char) => char.charCodeAt(0));
}

async function marketBlobSha(bytes) {
  const header = utf8.encode("blob " + bytes.length + "\0");
  const blob = new Uint8Array(header.length + bytes.length);
  blob.set(header);
  blob.set(bytes, header.length);
  const digest = await crypto.subtle.digest("SHA-1", blob);
  return Array.from(new Uint8Array(digest), (byte) => byte.toString(16).padStart(2, "0")).join("");
}

async function marketRequest(source, path, { body, maxBytes = 2 * 1024 * 1024 } = {}) {
  const { address: repo, token } = source;
  if (source.source === "team") {
    const response = await invoke("team_market_request", { address: repo, token, path, body: body ?? null });
    if (response.status >= 200 && response.status < 300) return response.value;
    const error = Error("团队市场请求失败（" + response.status + "）");
    error.status = response.status;
    throw error;
  }
  if (!marketRepoPattern.test(repo) || /\/\.{1,2}$/.test(repo)) throw Error("市场仓库地址无效");
  const headers = { Accept: "application/vnd.github+json" };
  if (token) headers.Authorization = "Bearer " + token;
  if (body) headers["Content-Type"] = "application/json";
  let response;
  try {
    response = await fetch("https://api.github.com/repos/" + repo + path, {
      method: body ? "PUT" : "GET",
      body: body ? JSON.stringify(body) : undefined,
      headers,
      redirect: "error",
      credentials: "omit",
      signal: AbortSignal.timeout(15000),
    });
  } catch {
    throw Error("无法连接 GitHub，请检查网络和代理");
  }
  if (!response.ok) {
    if (response.body) await response.body.cancel();
    const messages = {
      401: "GitHub 令牌无效或已过期",
      403: "GitHub 拒绝访问或已达请求上限，请检查令牌权限",
      404: "找不到 GitHub 仓库或资源，请检查地址和读取权限",
      409: "仓库发生写入冲突，请重试",
      422: "GitHub 拒绝写入，请检查仓库分支保护和内容权限",
      429: "GitHub 请求过于频繁，请稍后重试",
    };
    const error = Error(messages[response.status] ?? "GitHub 请求失败（" + response.status + "）");
    error.status = response.status;
    throw error;
  }
  if (!response.body) throw Error("GitHub 返回了空响应");
  const reader = response.body.getReader();
  const decoder = new TextDecoder("utf-8", { fatal: true });
  let size = 0;
  let text = "";
  try {
    while (true) {
      const { done, value } = await reader.read();
      if (done) break;
      size += value.length;
      if (size > maxBytes) throw Error("GitHub 响应超过大小限制");
      text += decoder.decode(value, { stream: true });
    }
    return JSON.parse(text + decoder.decode());
  } finally {
    await reader.cancel().catch(() => {});
    reader.releaseLock();
  }
}

function marketEntries(files) {
  if (!Array.isArray(files)) throw Error("市场目录应为 GitHub 文件夹");
  const entries = [];
  for (const file of files) {
    if (file?.type !== "file" || !Number.isInteger(file.size) || file.size < 1 || file.size > maxMarketPackage) continue;
    const parsed = typeof file.name === "string" && file.name.match(marketFilePattern);
    if (!parsed || parsed[1] !== file.sha) continue;
    try {
      const name = decodeUtf8.decode(marketDecodeBase64(parsed[2].replace(/-/g, "+").replace(/_/g, "/")));
      if (name.trim() === name && name && !/[\x00-\x1f\x7f]/.test(name)) entries.push({ name, sha: file.sha });
    } catch {
      // An unrelated or malformed filename is not a market entry.
    }
  }
  return entries.sort((a, b) => a.name.localeCompare(b.name, "zh-CN"));
}

async function marketRefresh() {
  const request = ++market.request;
  const source = activeMarket();
  const { kind } = market;
  market.loading = true;
  market.error = false;
  market.status = "正在加载市场…";
  market.entries = [];
  if (page === "market") render();
  try {
    let files;
    try {
      files = await marketRequest(source, "/contents/marketplace/" + kind);
    } catch (error) {
      if (error.status !== 404) throw error;
      const root = await marketRequest(source, "/contents");
      if (!Array.isArray(root)) throw Error("无法读取仓库目录");
      files = [];
    }
    if (request !== market.request) return;
    market.entries = marketEntries(files);
    market.status = files.length >= 1000 ? "GitHub 此目录最多返回 1,000 项" : "";
  } catch (error) {
    if (request !== market.request) return;
    market.error = true;
    market.status = error.message ?? String(error);
  } finally {
    if (request === market.request) {
      market.loading = false;
      if (page === "market") render();
    }
  }
}

function marketDialog(title, content, actionLabel, confirm) {
  const dialog = byId("market-dialog");
  const heading = node("div", null, "drawer-title");
  const name = node("h2", title);
  name.id = "market-dialog-title";
  const cancel = button("取消", () => dialog.close());
  const feedback = node("p", null, "market-feedback");
  feedback.setAttribute("role", "status");
  const submit = button(actionLabel, async () => {
    submit.disabled = cancel.disabled = true;
    feedback.classList.remove("test-error");
    feedback.textContent = "正在处理…";
    try {
      const message = await confirm();
      dialog.close();
      market.error = false;
      market.status = message;
      if (page === "market") render();
    } catch (error) {
      feedback.classList.add("test-error");
      feedback.textContent = error.message ?? String(error);
    } finally {
      submit.disabled = cancel.disabled = false;
    }
  }, "primary");
  dialog.oncancel = (event) => { if (submit.disabled) event.preventDefault(); };
  heading.append(name);
  const footer = node("footer", null, "market-dialog-footer");
  footer.append(feedback, cancel, submit);
  dialog.replaceChildren(heading, content, footer);
  dialog.showModal();
}

async function marketPreview(entry) {
  const source = activeMarket();
  const { kind } = market;
  const blob = await marketRequest(source, "/git/blobs/" + entry.sha, { maxBytes: 256 * 1024 });
  if (blob.encoding !== "base64" || blob.sha !== entry.sha || typeof blob.content !== "string" ||
      !Number.isInteger(blob.size) || blob.size < 1 || blob.size > maxMarketPackage) {
    throw Error("资源包大小或 Git 版本不匹配");
  }
  const bytes = marketDecodeBase64(blob.content);
  if (bytes.length !== blob.size || await marketBlobSha(bytes) !== entry.sha) {
    throw Error("下载内容与 Git 版本不匹配");
  }
  const packageText = decodeUtf8.decode(bytes);
  const talent = kind === "talent" || kind === "talent-group";
  const resource = await invoke(talent ? "market_preview_talents" : "market_preview", { package: packageText });
  if (resource.kind !== kind || resource.name !== entry.name) throw Error("资源包与目录条目不一致");
  if (page !== "market" || !sameMarket(source) ||
      market.kind !== kind || byId("market-dialog").open) return;
  const content = node("div", null, "market-dialog-body");
  content.append(node("p", source.address + " · " + marketKinds[kind], "muted"));
  if (talent) {
    for (const role of resource.roles) {
      content.append(node("h3", role.name), node("p", role.description), node("pre", role.instructions, "market-preview"));
    }
    if (resource.resources.length) content.append(node("p", "关联资源 · " + resource.resources.map((item) => item.name).join("、")));
    const model = select("install_model", names(data.config.models), null, "选择本地模型");
    const project = select("install_project", [["", "仅安装到角色库"], ...names(data.config.projects)], "");
    content.append(label("本地模型", model), label("加入项目", project));
    marketDialog(resource.name, content, "安装角色", async () => {
      if (!model.value) throw Error("请先配置并选择本地模型");
      const count = await invoke("market_import_talents", { package: packageText, modelId: model.value, projectId: project.value || null });
      await refresh();
      return count ? "已安装 " + count + " 个角色" : "本地已有相同角色，已应用所选项目";
    });
    return;
  }
  content.append(node("pre", resource.content, "market-preview"));
  if (kind === "mcp") content.append(node("p", "这是 MCP 模板。下载后在资源库补齐本机连接配置，再绑定角色。", "muted"));
  marketDialog(resource.name, content, "下载到资源库", async () => {
    const result = await invoke("market_import", { package: packageText });
    await refresh();
    return result.imported ? "已下载到资源库" : "资源库中已有相同内容";
  });
}

function marketUpload(config) {
  const source = activeMarket();
  const talent = market.kind === "talent" || market.kind === "talent-group";
  const group = market.kind === "talent-group";
  const resources = Object.entries(config.resources);
  const content = node("div", null, "market-dialog-body");
  const picker = select("market_resource", talent ? names(config.roles) : resources.map(([id, resource]) =>
    [id, kinds[resource.kind] + " · " + resource.name]), resources.find(([, resource]) => resource.kind === market.kind)?.[0]);
  picker.multiple = group;
  if (group) picker.size = Math.min(8, picker.options.length);
  const name = control("talent_group_name", "");
  const preview = node("pre", null, "market-preview");
  let selection = 0;
  let prepared;
  const showSelection = async () => {
    const request = ++selection;
    prepared = undefined;
    preview.textContent = "正在生成发布预览…";
    try {
      const packageText = talent ? await invoke("market_export_talents", {
        name: name.value, roleIds: [...picker.selectedOptions].map((option) => option.value),
      }) : await invoke("market_export", { resourceId: picker.value });
      if (request !== selection) return;
      const resource = JSON.parse(packageText);
      if (group && resource.kind !== "talent-group") throw Error("请为人才组选择 2 至 24 个角色");
      preview.textContent = talent ? JSON.stringify(resource, null, 2) : resource.kind === "mcp"
        ? JSON.stringify(JSON.parse(resource.content), null, 2) : resource.content;
      prepared = { resource, packageText };
    } catch (error) {
      if (request === selection) preview.textContent = error.message ?? String(error);
    }
  };
  picker.onchange = () => void showSelection();
  name.oninput = () => void showSelection();
  void showSelection();
  content.append(node("p", "发布到 " + source.address, "muted"));
  if (group) content.append(label("人才组名称", name));
  content.append(label(talent ? "本地角色" : "本地资源", picker), preview);
  marketDialog("上传资源", content, "发布到市场", async () => {
    if (!prepared) throw Error("请先选择能够生成发布预览的资源");
    const { resource, packageText } = prepared;
    const bytes = utf8.encode(packageText);
    const sha = await marketBlobSha(bytes);
    const filename = marketBase64(utf8.encode(resource.name)).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
    const path = "/contents/marketplace/" + resource.kind + "/" + sha + "--" + filename + ".json";
    let alreadyPublished = false;
    try {
      await marketRequest(source, path, {
        body: { message: "Publish " + resource.kind + " resource", content: marketBase64(bytes) },
      });
    } catch (error) {
      if (![409, 422].includes(error.status)) throw error;
      const existing = await marketRequest(source, path).catch(() => null);
      if (existing?.sha !== sha) throw error;
      alreadyPublished = true;
    }
    if (page === "market" && sameMarket(source)) {
      market.kind = resource.kind;
      await marketRefresh();
      if (market.error) return "已发布。市场列表刷新失败，请重试刷新。";
    }
    return alreadyPublished ? "市场已有相同内容" : "已发布到市场";
  });
}

function openMarketSettings() {
  const fields = node("div", null, "market-dialog-body");
  const source = select("market_source", [["github", "GitHub 资源库"], ["team", "团队市场"]], market.source);
  const repo = control("repo", market.repo, false, false);
  repo.placeholder = "owner/repo";
  const team = control("team_url", market.team, false, false);
  team.placeholder = "https://market.example.com";
  const token = control("token", activeMarket().token, false, false);
  token.type = "password";
  token.autocomplete = "off";
  token.placeholder = "私有市场或发布时使用";
  const repoField = label("GitHub 仓库", repo);
  const teamField = label("团队市场服务地址", team);
  const show = () => {
    repoField.hidden = source.value !== "github";
    teamField.hidden = source.value !== "team";
    token.value = source.value === "team" ? market.teamToken : market.token;
  };
  source.onchange = show;
  show();
  fields.append(label("市场来源", source), repoField, teamField, label("令牌（仅本次运行）", token));
  marketDialog("市场配置", fields, "保存并连接", async () => {
    if (source.value === "team") {
      const url = new URL(team.value.trim());
      if ((url.protocol !== "https:" && !(url.protocol === "http:" && ["127.0.0.1", "[::1]", "localhost"].includes(url.hostname))) ||
          url.username || url.password || url.search || url.hash) throw Error("请输入有效的团队市场 HTTPS 地址");
      market.team = url.href.replace(/\/$/, "");
      market.teamToken = token.value.trim();
      localStorage.setItem(marketTeamPreference, market.team);
    } else {
      market.repo = marketRepo(repo.value);
      market.token = token.value.trim();
      localStorage.setItem(marketRepoPreference, market.repo);
    }
    market.source = source.value;
    localStorage.setItem(marketSourcePreference, market.source);
    setTimeout(() => void marketRefresh(), 0);
    return "已保存市场配置";
  });
}

function renderMarket(config, content) {
  const source = activeMarket();
  const talent = market.kind === "talent" || market.kind === "talent-group";
  const upload = button(talent ? "↑ 发布" + marketKinds[market.kind] : "↑ 上传资源", () => marketUpload(config), "primary");
  const minimum = market.kind === "talent-group" ? 2 : 1;
  upload.disabled = !source.address || !source.token || Object.keys(talent ? config.roles : config.resources).length < minimum;
  if (upload.disabled) upload.title = "连接市场、填写写入令牌并添加本地资源或角色后可上传";
  heading("工作区管理", button("配置", openMarketSettings), upload);

  const categories = node("div", null, "resource-nav market-kinds");
  categories.setAttribute("role", "group");
  categories.setAttribute("aria-label", "市场资源类型");
  for (const [kind, title] of Object.entries(marketKinds)) {
    const category = button(title, () => {
      market.kind = kind;
      if (activeMarket().address) void marketRefresh();
      else render();
      byId("market-kind-" + kind)?.focus({ preventScroll: true });
    });
    category.id = "market-kind-" + kind;
    category.setAttribute("aria-current", kind === market.kind ? "page" : "false");
    categories.append(category);
  }
  const reload = button("刷新", () => marketRefresh(), "market-refresh");
  reload.disabled = !source.address || market.loading;
  categories.append(reload);
  content.append(categories);
  const feedback = node("p", market.status, market.error ? "test-error" : "muted");
  feedback.setAttribute("role", "status");
  content.append(feedback);

  if (!source.address) {
    content.append(emptyState("连接资源市场", "在配置中连接 GitHub 资源库或团队市场后，可以浏览、下载和发布。"));
  } else if (market.entries?.length) {
    const cards = node("div", null, "tile-grid market-grid");
    for (const entry of market.entries) {
      const card = tile("↓", entry.name, "查看并下载", async () => {
        card.disabled = true;
        try {
          await marketPreview(entry);
        } catch (error) {
          if (feedback.isConnected) {
            feedback.className = "test-error";
            feedback.textContent = error.message ?? String(error);
          }
        } finally {
          card.disabled = false;
        }
      });
      cards.append(card);
    }
    content.append(cards);
  } else if (!market.loading && !market.error) {
    content.append(emptyState("暂无" + kinds[market.kind], "可从本地资源库发布第一项资源。"));
  }
  if (source.address && market.entries === null && !market.loading) {
    queueMicrotask(() => { if (page === "market" && market.entries === null && !market.loading) void marketRefresh(); });
  }
}
