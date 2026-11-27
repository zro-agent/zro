// Settings: three flat sections on one scrolling page, no tabs.
const zroSettings = (() => {
  const { api } = zroApi;

  function section(title, hint) {
    const box = document.createElement("section");
    box.className = "section";
    const heading = document.createElement("h2");
    heading.textContent = title;
    box.append(heading);
    if (hint) {
      const note = document.createElement("p");
      note.className = "hint";
      note.textContent = hint;
      box.append(note);
    }
    return box;
  }

  function field(label, input) {
    const wrapper = document.createElement("label");
    wrapper.className = "field";
    const text = document.createElement("span");
    text.className = "field-label";
    text.textContent = label;
    wrapper.append(text, input);
    return wrapper;
  }

  function create({ onSaved }) {
    const root = document.createElement("section");
    root.id = "view-settings";
    root.className = "settings hidden";
    root.innerHTML = `<div class="settings-inner">
      <div class="settings-head">
        <div><h1>Settings</h1><p>Provider, folder, and the agent.</p></div>
        <button id="close-settings" class="btn btn-sm">Back to chat</button>
      </div>
      <div id="settings-body"></div>
      <p id="settings-toast" class="toast hidden"></p>
    </div>`;

    const body = root.querySelector("#settings-body");
    const toastBox = root.querySelector("#settings-toast");
    let maskedKey = "";
    let browsing = "~";
    let toastTimer = null;

    function toast(message, kind = "ok") {
      toastBox.textContent = message;
      toastBox.className = `toast${kind === "error" ? " error" : ""}`;
      clearTimeout(toastTimer);
      toastTimer = setTimeout(() => toastBox.classList.add("hidden"), 2600);
    }

    // --- provider ---
    const urlInput = document.createElement("input");
    urlInput.id = "provider-url";
    urlInput.className = "input mono";
    urlInput.placeholder = "https://api.openai.com/v1";
    const keyInput = document.createElement("input");
    keyInput.id = "provider-key";
    keyInput.className = "input mono";
    keyInput.type = "password";
    keyInput.autocomplete = "off";
    keyInput.placeholder = "sk-…";
    const modelInput = document.createElement("input");
    modelInput.id = "provider-model";
    modelInput.className = "input mono";
    const fetchButton = document.createElement("button");
    fetchButton.id = "refresh-models";
    fetchButton.className = "btn btn-sm";
    fetchButton.textContent = "Fetch";
    const modelRow = document.createElement("div");
    modelRow.className = "row";
    modelRow.append(modelInput, fetchButton);
    const modelCount = document.createElement("span");
    modelCount.className = "hint";
    const saveProvider = document.createElement("button");
    saveProvider.id = "save-provider";
    saveProvider.className = "btn btn-primary btn-sm";
    saveProvider.textContent = "Save";
    const providerActions = document.createElement("div");
    providerActions.className = "right";
    providerActions.append(saveProvider);

    const provider = section("Provider", "The endpoint that answers, and the model it defaults to.");
    provider.append(
      field("Endpoint", urlInput),
      field("API key", keyInput),
      field("Default model", modelRow),
      modelCount,
      providerActions,
    );

    // --- workspace ---
    const pathInput = document.createElement("input");
    pathInput.id = "workspace-path";
    pathInput.className = "input mono";
    pathInput.placeholder = "/home/you/project";
    const upButton = document.createElement("button");
    upButton.className = "btn btn-sm";
    upButton.textContent = "↑";
    const useButton = document.createElement("button");
    useButton.id = "workspace-use";
    useButton.className = "btn btn-primary btn-sm";
    useButton.textContent = "Use";
    const pathRow = document.createElement("div");
    pathRow.className = "row";
    pathRow.append(pathInput, upButton, useButton);
    const entries = document.createElement("ul");
    entries.className = "list box";
    const toolList = document.createElement("ul");
    toolList.className = "list box";

    const workspace = section("Workspace", "Tools may only touch this folder. Every chat shares it.");
    workspace.append(pathRow, entries, field("Tools", toolList));

    // --- agent ---
    const nameInput = document.createElement("input");
    nameInput.id = "agent-name";
    nameInput.className = "input";
    nameInput.maxLength = 80;
    const descriptionInput = document.createElement("input");
    descriptionInput.id = "agent-description";
    descriptionInput.className = "input";
    descriptionInput.maxLength = 500;
    const instructionsInput = document.createElement("textarea");
    instructionsInput.id = "agent-instructions";
    instructionsInput.className = "textarea";
    instructionsInput.rows = 8;
    instructionsInput.maxLength = 20000;
    const saveAgent = document.createElement("button");
    saveAgent.id = "save-agent";
    saveAgent.className = "btn btn-primary btn-sm";
    saveAgent.textContent = "Save";
    const agentActions = document.createElement("div");
    agentActions.className = "right";
    agentActions.append(saveAgent);

    const agent = section("Agent", "The instructions every reply starts from.");
    agent.append(
      field("Name", nameInput),
      field("Description", descriptionInput),
      field("Instructions", instructionsInput),
      agentActions,
    );

    body.append(provider, workspace, agent);

    // --- behaviour ---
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
