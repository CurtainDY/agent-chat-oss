export const inject = ["credentials", "llm"];

export function apply(ctx) {
  // Discover after the subscription plugin has mounted on the same profile.
  setTimeout(async () => {
    try {
      const provider = process.env.AGENT_CHAT_CATALOG_PROVIDER || "openai-codex";
      const [native, plugin, ...refs] = await Promise.all([
        ctx.credentials.describeRecord("llm-pi-ai/openai-codex"),
        ctx.credentials.describeRecord("codex-subscription/accounts"),
        ctx.credentials.describe("OPENAI_CODEX_SUBSCRIPTION_OAUTH"),
        ctx.credentials.describe("WSL043_OPENAI_CODEX_OAUTH"),
      ]);
      const nativeSubscription = Boolean(native.configured);
      const pluginSubscription = Boolean(plugin.configured || refs.some((ref) => ref.configured));
      let models = [];
      let catalogError;
      if (process.env.AGENT_CHAT_DSH_GRANTS_ONLY !== "1") {
        try {
          models = await ctx.llm.listModels(provider);
        } catch (error) {
          catalogError = error?.code ?? "目录不可用";
        }
      }
      console.log("AGENT_CHAT_DSH_CATALOG " + JSON.stringify({
        subscription: pluginSubscription,
        nativeSubscription,
        pluginSubscription,
        catalogError,
        models: models.map(({id, name}) => ({id, name})),
      }));
    } catch (error) {
      console.log("AGENT_CHAT_DSH_CATALOG " + JSON.stringify({
        error: error?.code ?? "目录不可用",
      }));
    } finally {
      ctx.get("appExit")(0);
    }
  }, 250);
}
