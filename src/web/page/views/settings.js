// Settings view: three flat sections on one scrolling page, no tabs.
const zroSettings = (() => {
  const SECTIONS = ["provider", "workspace", "agent"];

  async function create({ onSaved } = {}) {
    const { api } = zroApi;
    const root = await zroFragments.load("settings");

    const body = root.querySelector("#settings-body");
    const toastBox = root.querySelector("#settings-toast");
    const sections = await Promise.all(SECTIONS.map((name) => zroFragments.load(name)));
    body.append(...sections);

    const $ = (id) => root.querySelector(`#${id}`);
    const providerSelect = $("provider-select");
    const kindSelect = $("provider-kind");
    const addProvider = $("provider-add");
    const removeProvider = $("provider-remove");
    const defaultProvider = $("provider-default");
    const urlInput = $("provider-url");
    const keyInput = $("provider-key");
    const modelInput = $("provider-model");
    const fetchButton = $("refresh-models");
    const modelCount = $("model-count");
    const saveProvider = $("save-provider");
    const pathInput = $("workspace-path");
    const upButton = $("workspace-up");
    const useButton = $("workspace-use");
    const entries = $("workspace-entries");
    const toolList = $("tool-list");
    const pluginList = $("plugin-list");
    const pluginCount = $("plugin-count");
    const reloadButton = $("reload-extensions");
    const nameInput = $("agent-name");
    const descriptionInput = $("agent-description");
    const instructionsInput = $("agent-instructions");
    const saveAgent = $("save-agent");

    let maskedKey = "";
    let browsing = "~";
    let toastTimer = null;

    function toast(message, kind = "ok") {
      toastBox.textContent = message;
      toastBox.classList.toggle("error", kind === "error");
      toastBox.hidden = false;
      clearTimeout(toastTimer);
      toastTimer = setTimeout(() => {
        toastBox.hidden = true;
      }, 2600);
    }

    let selectedProvider = "";
    let providerKinds = [];
    let providersCache = [];
    let config_default_provider_id = "";

    // Fills the fields from one provider, keeping whatever the user was editing
    // out of the picture: the form always mirrors the selected entry.
    function showProvider(id) {
      selectedProvider = id;
      const provider = providersCache.find((entry) => entry.id === id);
      if (!provider) return;
      providerSelect.value = id;
      kindSelect.value = provider.kind ?? "openai-compatible";
      urlInput.value = provider.base_url ?? "";
      keyInput.value = provider.api_key ?? "";
      maskedKey = provider.api_key ?? "";
      modelInput.value = provider.model ?? "";
      // The last provider cannot go, and the search box is only useful on some kinds.
      removeProvider.disabled = providersCache.length < 2;
      defaultProvider.disabled = id === config_default_provider_id;
    }

    async function loadConfig() {
      const config = await api.config();
      providersCache = config.providers ?? [];
      config_default_provider_id = config.default_provider_id ?? "";
      providerKinds = config.provider_kinds ?? ["openai-compatible"];
      window.zroActiveProvider = config_default_provider_id;

      kindSelect.replaceChildren();
      for (const kind of providerKinds) kindSelect.append(new Option(kind, kind));

      providerSelect.replaceChildren();
      for (const provider of providersCache) {
        // The default is marked so the picker explains which one new chats use.
        const label =
          provider.id === config_default_provider_id ? `${provider.id} (default)` : provider.id;
        providerSelect.append(new Option(label, provider.id));
      }

      // Keep the selection across a reload; fall back to the default after a delete.
      const wanted = providersCache.some((p) => p.id === selectedProvider)
        ? selectedProvider
        : config_default_provider_id || providersCache[0]?.id || "";
      showProvider(wanted);
      pathInput.value = config.workspace ?? "";
      browsing = config.workspace ?? "~";
    }

    async function loadAgent() {
      const agentConfig = await api.mainAgent();
      nameInput.value = agentConfig.name ?? "";
      descriptionInput.value = agentConfig.description ?? "";
      instructionsInput.value = agentConfig.instructions ?? "";
    }

    async function browse(path) {
      try {
        const listing = await api.browse(path);
        browsing = listing.path;
        pathInput.value = listing.path;
        entries.replaceChildren();
        for (const entry of listing.entries) {
          const item = document.createElement("li");
          const button = document.createElement("button");
          const marker = document.createElement("span");
          marker.textContent = entry.directory ? "▸" : "·";
          const name = document.createElement("span");
          name.textContent = entry.name;
          button.append(marker, name);
          if (entry.directory) button.addEventListener("click", () => browse(`${listing.path}/${entry.name}`));
          else button.disabled = true;
          item.append(button);
          entries.append(item);
        }
      } catch (error) {
        toast(error.message, "error");
      }
    }

    async function loadTools() {
      try {
        const tools = await api.tools();
        toolList.replaceChildren();
        for (const tool of tools) {
          const item = document.createElement("li");
          item.className = "tool-row";
          const name = document.createElement("code");
          name.textContent = tool.name;
          const description = document.createElement("span");
          description.textContent = tool.description;
          item.append(name, description);
          toolList.append(item);
        }
      } catch (error) {
        toast(error.message, "error");
      }
    }

    async function loadPlugins(listing) {
      const loaded = listing ?? (await api.extensions());
      pluginCount.textContent = loaded.tools.length
        ? `${loaded.tools.length} tools, ${loaded.plugins.length} plugins`
        : "no plugin tools yet";
      pluginList.replaceChildren();
      for (const plugin of loaded.plugins) {
        const item = document.createElement("li");
        item.className = "tool-row";
        const name = document.createElement("code");
        name.textContent = plugin.name;
        const detail = document.createElement("span");
        detail.textContent = [
          plugin.tools.length ? `tools: ${plugin.tools.join(", ")}` : "no tools",
          plugin.hooks.length ? `hooks: ${plugin.hooks.join(", ")}` : "no hooks",
        ].join(" · ");
        item.append(name, detail);
        pluginList.append(item);
      }
    }

    reloadButton.addEventListener("click", async () => {
      reloadButton.disabled = true;
      try {
        // Rebuilding an agent starts processes, so give it room before giving up.
        const listing = await api.reloadExtensions();
        await loadPlugins(listing);
        await Promise.all([loadTools(), onSaved?.()]);
        toast("Plugins reloaded");
      } catch (error) {
        toast(error.message, "error");
      } finally {
        reloadButton.disabled = false;
      }
    });

    providerSelect.addEventListener("change", () => {
      showProvider(providerSelect.value);
    });

    saveProvider.addEventListener("click", async () => {
      const id = selectedProvider;
      if (!id) return;
      const key = keyInput.value;
      const request = {
        id,
        kind: kindSelect.value,
        base_url: urlInput.value.trim(),
        model: modelInput.value.trim(),
      };
      // Sending the masked key back would store asterisks, so only a real edit goes.
      if (key && key !== maskedKey) request.api_key = key;
      try {
        await api.saveProvider(id, request);
        await loadConfig();
        await onSaved?.();
        toast("Provider saved");
      } catch (error) {
        toast(error.message, "error");
      }
    });

    addProvider.addEventListener("click", async () => {
      const id = (window.prompt("Provider id, e.g. claude or local-ollama") ?? "").trim();
      if (!id) return;
      const kind = kindSelect.value || "openai-compatible";
      const base_url = (window.prompt(`Endpoint for ${kind}`, urlInput.value) ?? "").trim();
      if (!base_url) return;
      try {
        await api.addProvider({ id, kind, base_url });
        selectedProvider = id;
        await loadConfig();
        await onSaved?.();
        toast(`Added ${id}`);
      } catch (error) {
        toast(error.message, "error");
      }
    });

    removeProvider.addEventListener("click", async () => {
      const id = selectedProvider;
      if (!id) return;
      if (!window.confirm(`Remove the provider "${id}"?`)) return;
      try {
        selectedProvider = "";
        await api.removeProvider(id);
        await loadConfig();
        await onSaved?.();
        toast(`Removed ${id}`);
      } catch (error) {
        toast(error.message, "error");
      }
    });

    defaultProvider.addEventListener("click", async () => {
      const id = selectedProvider;
      if (!id) return;
      try {
        await api.setDefaultProvider(id);
        await loadConfig();
        await onSaved?.();
        toast(`New chats use ${id}`);
      } catch (error) {
        toast(error.message, "error");
      }
    });

    fetchButton.addEventListener("click", async () => {
      try {
        const models = await api.models(selectedProvider);
        modelCount.textContent = models.length
          ? `${models.length} models: ${models.slice(0, 4).join(", ")}…`
          : "the endpoint returned no models";
      } catch (error) {
        modelCount.textContent = error.message;
      }
    });

    upButton.addEventListener("click", () => {
      const parent = browsing.replace(/\/[^/]+\/?$/, "") || "/";
      void browse(parent);
    });

    useButton.addEventListener("click", async () => {
      try {
        await api.saveConfig({ workspace: pathInput.value.trim() });
        await onSaved?.();
        toast("Workspace set; the next turn uses it");
      } catch (error) {
        toast(error.message, "error");
      }
    });

    saveAgent.addEventListener("click", async () => {
      try {
        await api.saveMainAgent({
          name: nameInput.value,
          description: descriptionInput.value,
          instructions: instructionsInput.value,
        });
        toast("Agent saved");
      } catch (error) {
        toast(error.message, "error");
      }
    });

    root.querySelector("#close-settings").addEventListener("click", () => {
      location.hash = "";
    });

    return {
      root,
      async show() {
        try {
          await loadConfig();
          await loadAgent();
          await Promise.all([browse(browsing), loadTools(), loadPlugins()]);
        } catch (error) {
          toast(error.message, "error");
        }
      },
    };
  }

  return { create };
})();
