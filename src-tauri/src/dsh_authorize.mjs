import { execFile } from "node:child_process";
import { channel } from "node:diagnostics_channel";
import { join } from "node:path";
import { promisify } from "node:util";

export const inject = ["authorization", "credentials"];
const run = promisify(execFile);
const marker = "AGENT_CHAT_DSH_AUTH ";

async function openBrowser(value) {
  const url = new URL(value);
  if (url.origin !== "https://auth.openai.com" || url.pathname !== "/oauth/authorize") {
    throw new Error("UNEXPECTED_AUTH_URL");
  }
  if (process.platform === "win32") {
    const { SystemRoot, WINDIR, PATH, PATHEXT, TEMP, TMP, USERPROFILE, LOCALAPPDATA, APPDATA } = process.env;
    const program = join(SystemRoot, "System32", "WindowsPowerShell", "v1.0", "powershell.exe");
    await run(program, [
      "-NoProfile", "-NonInteractive", "-Command",
      "Start-Process -FilePath $env:AGENT_CHAT_AUTH_URL -ErrorAction Stop",
    ], {
      env: { SystemRoot, WINDIR, PATH, PATHEXT, TEMP, TMP, USERPROFILE, LOCALAPPDATA, APPDATA,
        AGENT_CHAT_AUTH_URL: url.href },
      windowsHide: true,
      timeout: 15_000,
    });
    return;
  }
  await run(process.platform === "darwin" ? "open" : "xdg-open", [url.href], { timeout: 15_000 });
}

export function apply(ctx) {
  setTimeout(async () => {
    const attempt = new AbortController();
    let timedOut = false;
    const deadline = setTimeout(() => {
      timedOut = true;
      attempt.abort();
    }, 285_000);
    let browserError = false;
    let callbackReceived = false;
    const requests = channel("http.server.request.start");
    const observeCallback = ({ request, response, server }) => {
      if (server.address()?.port !== 1455 || request.method !== "GET" ||
          request.url?.split("?", 1)[0] !== "/auth/callback") return;
      callbackReceived = true;
      response.once("finish", () => {
        console.log(marker + "callback-" + response.statusCode);
      });
    };
    requests.subscribe(observeCallback);
    try {
      const key = "llm-pi-ai/openai-codex";
      if ((await ctx.credentials.describeRecord(key)).configured) {
        console.log(marker + "authorized");
        return;
      }
      const result = await ctx.authorization.begin({
        key,
        method: "oauth",
        signal: attempt.signal,
        interaction: {
          notify({ url }) {
            if (!url) return;
            void openBrowser(url).then(() => console.log(marker + "browser-opened"), () => {
              browserError = true;
              attempt.abort();
            });
          },
          prompt({ kind, options, signal }) {
            if (kind === "select" && options?.some(({ id }) => id === "browser")) {
              return Promise.resolve("browser");
            }
            if (kind !== "text" || !signal) {
              return Promise.reject(new Error("UNSUPPORTED_AUTH_PROMPT"));
            }
            // pi-ai withdraws its optional text prompt when the browser callback wins.
            return new Promise((_, reject) => {
              if (signal.aborted) reject(signal.reason);
              else signal.addEventListener("abort", () => reject(signal.reason), { once: true });
            });
          },
        },
      });
      const status = browserError ? "browser-error" :
        timedOut ? (callbackReceived ? "failed-after-callback" : "timeout") : result.status;
      console.log(marker + status);
    } catch (error) {
      const code = callbackReceived ? "failed-after-callback" :
        typeof error?.code === "string" && /^[A-Z_]+$/.test(error.code) ? error.code : "failed";
      console.log(marker + code);
    } finally {
      clearTimeout(deadline);
      requests.unsubscribe(observeCallback);
      ctx.get("appExit")(0);
    }
  }, 250);
}
