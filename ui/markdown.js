"use strict";

function appendMarkdownInline(parent, text) {
  const tokens = /\x60([^`\n]+)\x60|\*\*([^*\n]+)\*\*|\[([^\]\n]+)\]\(([^\s)]+)\)/g;
  let position = 0;
  for (const token of text.matchAll(tokens)) {
    parent.append(text.slice(position, token.index));
    if (token[1]) parent.append(node("code", token[1]));
    else if (token[2]) parent.append(node("strong", token[2]));
    else {
      try {
        const url = new URL(token[4]);
        if (["https:", "http:", "mailto:"].includes(url.protocol)) {
          const link = node("a", token[3]);
          link.href = url.href;
          link.target = "_blank";
          link.rel = "noopener noreferrer";
          parent.append(link);
        } else parent.append(token[0]);
      } catch {
        parent.append(token[0]);
      }
    }
    position = token.index + token[0].length;
  }
  parent.append(text.slice(position));
}

function markdown(content, className = "") {
  const box = node("div", null, "markdown " + className);
  const lines = String(content ?? "").replace(/\r\n?/g, "\n").split("\n");
  const bullet = /^\s*(?:([-+*])|(\d+)\.)\s+(.+)$/;
  const fence = /^\s*```/;
  const columns = (line) => line.trim().replace(/^\||\|$/g, "").split("|").map((cell) => cell.trim());
  for (let index = 0; index < lines.length; index += 1) {
    const line = lines[index];
    if (!line.trim()) continue;
    if (fence.test(line)) {
      const code = [];
      while (++index < lines.length && !fence.test(lines[index])) code.push(lines[index]);
      const block = node("pre");
      block.append(node("code", code.join("\n")));
      box.append(block);
      continue;
    }
    const heading = line.match(/^\s*(#{1,6})\s+(.+)$/);
    if (heading) {
      const element = node("h" + Math.min(heading[1].length + 1, 6));
      appendMarkdownInline(element, heading[2]);
      box.append(element);
      continue;
    }
    const entry = line.match(bullet);
    if (entry) {
      const ordered = Boolean(entry[2]);
      const list = node(ordered ? "ol" : "ul");
      if (ordered) list.start = Number(entry[2]);
      let match = entry;
      while (match && Boolean(match[2]) === ordered) {
        const item = node("li");
        appendMarkdownInline(item, match[3]);
        list.append(item);
        match = lines[++index]?.match(bullet);
      }
      index -= 1;
      box.append(list);
      continue;
    }
    if (/^\s*>/.test(line)) {
      const quote = node("blockquote");
      while (index < lines.length && /^\s*>/.test(lines[index])) {
        const paragraph = node("p");
        appendMarkdownInline(paragraph, lines[index++].replace(/^\s*>\s?/, ""));
        quote.append(paragraph);
      }
      index -= 1;
      box.append(quote);
      continue;
    }
    const divider = lines[index + 1];
    if (line.includes("|") && divider?.includes("|") && columns(divider).every((part) => /^:?-{3,}:?$/.test(part))) {
      const table = node("table");
      const wrap = node("div", null, "markdown-table");
      const header = table.createTHead().insertRow();
      const fields = columns(line);
      for (const field of fields) {
        const cell = node("th");
        cell.scope = "col";
        appendMarkdownInline(cell, field);
        header.append(cell);
      }
      const body = table.createTBody();
      index += 2;
      while (index < lines.length && lines[index].includes("|") && columns(lines[index]).length === fields.length) {
        const row = body.insertRow();
        for (const value of columns(lines[index++])) appendMarkdownInline(row.insertCell(), value);
      }
      index -= 1;
      wrap.append(table);
      box.append(wrap);
      continue;
    }
    const paragraph = node("p");
    appendMarkdownInline(paragraph, line);
    box.append(paragraph);
  }
  return box;
}
