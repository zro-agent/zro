// Settings view: three flat sections on one scrolling page, no tabs.
const zroSettings = (() => {
  const SECTIONS = ["provider", "workspace", "agent"];

  async function create({ onSaved } = {}) {
    const { api } = zroApi;
    const [shell] = await zroFragments.load("settings");
    const root = shell.firstElementChild;

    const body = root.querySelector("#settings-body");
    const toastBox = root.querySelector("#settings-toast");
    const sections = await Promise.all(SECTIONS.map((name) => zroFragments.load(name)));
    for (const [fragment] of sections) body.append(fragment.firstElementChild);

    const $ = (id) => root.querySelector(`#${id}`);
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
    const nameInput = $("agent-name");
    const descriptionInput = $("agent-description");
    const instructionsInput = $("agent-instructions");
    const saveAgent = $("save-agent");

    let maskedKey = "";
    let browsing = "~";
    let toastTimer = null;

    function toast(message, kind = "ok") {
      toastBox.textContent = message;
      toastBox.className = `toast${kind === "error" ? " error" : ""}`;
      clearTimeout(toastTimer);
      toastTimer = setTimeout(() => toastBox.classList.add("hidden"), 2600);
    }

    async function loadConfig() {
      const config = await api.config();
      urlInput.value = config.provider_url ?? "";
      modelInput.value = config.openai_model ?? "";
      keyInput.value = config.openai_api_key ?? "";
      maskedKey = config.openai_api_key ?? "";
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
          marker.className = "marker";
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
          name.className = "tool-name";
          name.textContent = tool.name;
          const description = document.createElement("span");
          description.className = "hint";
          description.textContent = tool.description;
          item.append(name, description);
          toolList.append(item);
        }
      } catch (error) {
        toast(error.message, "error");
      }
    }

    saveProvider.addEventListener("click", async () => {
      const key = keyInput.value;
      const request = {
        provider_url: urlInput.value.trim(),
        openai_model: modelInput.value.trim(),
      };
      if (key && key !== maskedKey) request.openai_api_key = key;
      try {
        await api.saveConfig(request);
        await loadConfig();
        await onSaved?.();
        toast("Provider saved");
      } catch (error) {
        toast(error.message, "error");
      }
    });

    fetchButton.addEventListener("click", async () => {
      try {
        const models = await api.models();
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
          await Promise.all([browse(browsing), loadTools()]);
        } catch (error) {
          toast(error.message, "error");
        }
      },
    };
  }

  return { create };
})();
