// Settings, a modal over the chat: one tab per section, each saved on its own.
const zroSettings = (() => {
  const SECTIONS = ["provider", "agent", "modules"];
  const TAB_KEY = "zro.settings.tab";
  const LIMIT = 20000; // validate_agent_settings in src/backend/agent/mod.rs

  function say(section, message, error = false) {
    // The section's own line, not one belonging to a form nested in it (a provider card's).
    const status = section.querySelector(":scope > .status, :scope > .actions > .status");
    status.textContent = message;
    status.classList.toggle("error", error);
  }

  // A row with a code-styled name, optional extra nodes after it, and a dim detail line.
  function row(name, detail, extras = []) {
    const item = document.createElement("li");
    item.className = "tool-row";
    const code = document.createElement("code");
    code.textContent = name;
    const text = document.createElement("span");
    text.textContent = detail;
    item.append(code, ...extras, text);
    return item;
  }

  function badge(label, title, quiet = false) {
    const chip = document.createElement("span");
    chip.className = quiet ? "badge quiet" : "badge";
    chip.textContent = label;
    if (title) chip.title = title;
    return chip;
  }

  function fillList(list, items, empty) {
    if (items.length) return list.replaceChildren(...items);
    const item = document.createElement("li");
    item.className = "empty-row";
    item.textContent = empty;
    list.replaceChildren(item);
  }

  function actionButton(label, onClick) {
    const button = document.createElement("button");
    button.type = "button";
    button.textContent = label;
    button.addEventListener("click", onClick);
    return button;
  }

  // Runs one section's loader so a failure is shown there and the others still load.
  async function attempt(section, work) {
    try {
      await work();
    } catch (error) {
      say(section, error.message, true);
    }
  }

  // A form that knows what the server last gave it: Save lights up only when a field
  // differs, Revert goes back to it. Fields are matched to data by their name.
  function bindForm(form, submit, onSync = () => {}) {
    const save = form.querySelector(".primary");
    const snapshot = () => JSON.stringify([...new FormData(form)]);
    let data = {};
    let baseline = "";
    const sync = () => {
      save.disabled = snapshot() === baseline;
      onSync();
    };
    // Puts values into the fields without calling them saved, so Save lights up.
    function set(next) {
      for (const field of form.elements) if (field.name in next) field.value = next[field.name] ?? "";
      sync();
    }
    function fill(next) {
      data = next;
      set(next);
      baseline = snapshot();
      sync();
    }
    form.addEventListener("input", () => {
      say(form, "");
      sync();
    });
    form.querySelector("[data-revert]")?.addEventListener("click", () => {
      say(form, "");
      fill(data);
    });
    form.addEventListener("submit", async (event) => {
      event.preventDefault();
      save.disabled = true;
      say(form, "Saving…");
      try {
        await submit(Object.fromEntries(new FormData(form)), fill);
        say(form, "Saved.");
      } catch (error) {
        say(form, error.message, true);
        sync();
      }
    });
    return { fill, set, isDirty: () => snapshot() !== baseline };
  }

  async function create({ onSaved, onPage, onClose } = {}) {
    const { api } = zroApi;
    const root = await zroFragments.load("settings");
    root.querySelector("#settings-body").append(
      ...(await Promise.all(SECTIONS.map((name) => zroFragments.load(name)))),
    );
    const $ = (id) => root.querySelector(`#${id}`);

    // ---- providers, each with the checklist of models its chat picker offers
    const providerList = $("provider-list");
    const providerBar = $("provider-bar");
    const providerForm = $("provider-form");
    const nameInput = $("provider-name");
    const urlInput = $("provider-url");
    const keyInput = $("provider-key");
    const urlField = $("provider-url-field");
    const keyField = $("provider-key-field");
    const fetchButton = $("refresh-models");
    const modelHint = $("model-hint");
    const modelTemplate = $("model-template");
    const loginTemplate = $("login-template");
    const modelSections = new Map(); // provider id -> its checklist, kept across list reloads
    const logins = new Map(); // provider id -> its sign-in panel
    const DEFAULT_KIND = { id: "openai-compatible", label: "OpenAI-compatible", auth: "api_key", base_url: "required", can_list_models: true };
    const KIND_GROUPS = { api_key: "API key", none: "Local", oauth: "Subscription (sign in)" };
    let kinds = [];
    let kind = DEFAULT_KIND; // what the form is showing
    let providers = [];
    let editing = null; // id of the provider in the form, or null when adding

    const kindOf = (provider) => kinds.find((k) => k.id === provider.kind) ?? { ...DEFAULT_KIND, id: provider.kind, label: provider.kind, auth: provider.auth };

    // Shows a new provider list and keeps each provider's checklist (and unsaved ticks) with it.
    function showProviders(next) {
      providers = next;
      for (const id of [...modelSections.keys(), ...logins.keys()]) {
        if (providers.some((p) => p.id === id)) continue;
        modelSections.delete(id);
        logins.get(id)?.stop();
        logins.delete(id);
      }
      providerList.replaceChildren(...providers.map(providerRow));
      void attempt(modelForm, suggestModels);
    }

    function providerRow(provider) {
      const item = document.createElement("li");
      item.className = provider.default ? "provider-card is-default" : "provider-card";
      const info = document.createElement("div");
      info.className = "folder-info";
      const name = document.createElement("strong");
      name.textContent = provider.name;
      name.append(badge(kindOf(provider).label, "", true));
      if (provider.default) name.append(badge("default"));
      if (provider.auth === "oauth") name.append(badge(provider.signed_in ? "signed in" : "signed out", "", !provider.signed_in));
      info.append(name);
      for (const detail of [provider.base_url, provider.auth === "api_key" && (provider.api_key ? `Key ${provider.api_key}` : "No key")]) {
        if (!detail) continue;
        const line = document.createElement("span");
        line.textContent = detail;
        info.append(line);
      }
      const actions = document.createElement("div");
      actions.className = "card-actions";
      if (provider.auth === "oauth") {
        actions.append(
          provider.signed_in
            ? actionButton("Sign out", () => changeProviders(async () => (await api.logoutProvider(provider.id), api.providers()), "Signed out."))
            : actionButton("Sign in", () => loginFor(provider).start()),
        );
      }
      actions.append(actionButton("Edit", () => openForm(provider)));
      if (!provider.default) {
        actions.append(actionButton("Make default", () => changeProviders(() => api.makeDefaultProvider(provider.id), "Default provider updated.")));
      }
      const remove = actionButton("Remove", () => removeProvider(provider));
      remove.disabled = providers.length < 2;
      actions.append(remove);
      item.append(info, actions, loginFor(provider).element, modelsFor(provider));
      return item;
    }

    // The sign-in panel of an oauth provider's card: it asks for a device code, shows it, and polls until
    // the user approves it in a browser. Cancel only stops watching; an existing sign-in is kept.
    function loginFor({ id, name }) {
      if (logins.has(id)) return logins.get(id);
      const element = loginTemplate.content.firstElementChild.cloneNode(true);
      element.hidden = true;
      const part = (key) => element.querySelector(`[data-${key}]`);
      let timer = null;
      let run = 0; // a newer run (or stop) makes older replies and timers do nothing

      const stop = () => {
        run++;
        clearTimeout(timer);
      };
      const close = () => {
        stop();
        element.hidden = true;
      };

      function render({ state, verification_uri: link, user_code: code, error }) {
        const failed = state === "failed" || state === "signed_out";
        part("code").hidden = !code || failed;
        part("user-code").textContent = code ?? "";
        part("copy").textContent = "Copy";
        if (link) part("link").href = link;
        part("link").hidden = !link;
        part("retry").hidden = !failed;
        part("spinner").hidden = failed;
        part("text").classList.toggle("error", failed);
        part("text").textContent = failed
          ? `Sign-in failed: ${error || "it did not finish"}.`
          : code
            ? "Waiting for you to approve in the browser…"
            : "Starting sign-in…";
      }

      function handle(reply, mine) {
        if (reply.state === "signed_in") {
          close();
          void changeProviders(() => api.providers(), `Signed in to ${name}.`);
          return;
        }
        render(reply);
        if (reply.state === "failed" || reply.state === "signed_out") return;
        timer = setTimeout(async () => {
          // The panel lives as long as the Providers tab is on screen.
          if (mine !== run) return;
          if (!root.open || $("section-provider").hidden) return close();
          const next = await api.loginStatus(id).catch((error) => ({ state: "failed", error: error.message }));
          if (mine === run) handle(next, mine);
        }, 2000);
      }

      async function start() {
        stop();
        const mine = run;
        element.hidden = false;
        render({ state: "pending" });
        const reply = await api.loginProvider(id).catch((error) => ({ state: "failed", error: error.message }));
        if (mine === run) handle(reply, mine);
      }

      part("retry").addEventListener("click", start);
      part("cancel").addEventListener("click", close);
      part("copy").addEventListener("click", async () => {
        const code = part("user-code");
        try {
          await navigator.clipboard.writeText(code.textContent);
          part("copy").textContent = "Copied";
        } catch {
          getSelection().selectAllChildren(code); // no clipboard here: leave it selected to copy by hand
        }
      });

      const login = { element, start, stop };
      logins.set(id, login);
      return login;
    }

    // Applies one change to the provider list, then tells the chat view to reload its providers.
    async function changeProviders(request, done) {
      say(providerBar, "Saving…");
      await attempt(providerBar, async () => {
        showProviders(await request());
        await onSaved?.();
        say(providerBar, done);
      });
    }

    function removeProvider({ id, name }) {
      if (!window.confirm(`Remove provider "${name}"? Chats using it will have to switch.`)) return;
      if (editing === id) closeForm();
      void changeProviders(() => api.removeProvider(id), "Provider removed.");
    }

    const kindSelect = zroDropdown.create({
      label: "Kind",
      onChange: (id) => {
        urlInput.value = "";
        applyKind(kinds.find((k) => k.id === id) ?? DEFAULT_KIND);
      },
    });
    $("provider-kind").append(kindSelect.element);

    // Kinds in groups: OpenAI-compatible first, then by how they sign in.
    function kindOptions() {
      const list = kinds.length ? kinds : [DEFAULT_KIND];
      const compatible = (k) => k.id.startsWith(DEFAULT_KIND.id);
      const groups = [["OpenAI-compatible", list.filter(compatible)]];
      for (const [auth, group] of Object.entries(KIND_GROUPS)) groups.push([group, list.filter((k) => !compatible(k) && k.auth === auth)]);
      return groups.filter(([, items]) => items.length).map(([group, items]) => ({ group, options: items.map((k) => ({ value: k.id, label: k.label })) }));
    }

    // The form asks only for what the kind uses.
    function applyKind(next) {
      kind = next;
      const saved = providers.find((p) => p.id === editing);
      urlField.hidden = kind.base_url === "fixed";
      urlInput.required = kind.base_url === "required";
      urlInput.placeholder = kind.base_url_default || "https://api.example.com/v1";
      keyField.hidden = kind.auth !== "api_key";
      $("key-hint").textContent = saved?.api_key ? `Saved key ${saved.api_key}. Leave blank to keep it.` : "";
      $("provider-fetch").hidden = !kind.can_list_models;
      modelHint.textContent = "";
    }

    function openForm(provider = null) {
      editing = provider?.id ?? null;
      providerForm.reset();
      $("provider-form-title").textContent = provider ? `Edit ${provider.name}` : "Add provider";
      nameInput.value = provider?.name ?? "";
      urlInput.value = provider?.base_url ?? "";
      kindSelect.setOptions(kindOptions());
      kindSelect.setValue(provider?.kind ?? DEFAULT_KIND.id);
      kindSelect.setDisabled(Boolean(provider)); // a provider's kind never changes
      applyKind(provider ? kindOf(provider) : kinds.find((k) => k.id === DEFAULT_KIND.id) ?? DEFAULT_KIND);
      setKeyShown(false);
      say(providerForm, "");
      providerForm.hidden = false;
      nameInput.focus();
    }

    function closeForm() {
      providerForm.hidden = true;
      editing = null;
    }

    function setKeyShown(show) {
      const toggle = $("toggle-key");
      keyInput.type = show ? "text" : "password";
      toggle.textContent = show ? "Hide" : "Show";
      toggle.setAttribute("aria-pressed", String(show));
    }

    $("toggle-key").addEventListener("click", () => setKeyShown(keyInput.type === "password"));
    $("provider-add").addEventListener("click", () => openForm());
    $("provider-cancel").addEventListener("click", closeForm);

    providerForm.addEventListener("submit", async (event) => {
      event.preventDefault();
      // The server only ever returns a masked key; a blank field means "keep the saved one".
      const body = { name: nameInput.value.trim() };
      if (editing === null) body.kind = kind.id;
      if (!urlField.hidden) body.base_url = urlInput.value.trim();
      if (!keyField.hidden && keyInput.value) body.api_key = keyInput.value;
      say(providerForm, "Saving…");
      try {
        showProviders(await (editing === null ? api.addProvider(body) : api.saveProvider(editing, body)));
        await onSaved?.();
        closeForm();
        say(providerBar, "Provider saved.");
      } catch (error) {
        say(providerForm, error.message, true);
      }
    });

    fetchButton.addEventListener("click", async () => {
      if (!urlInput.reportValidity()) return;
      const request = { provider_url: urlField.hidden ? "" : urlInput.value.trim() };
      // A saved provider is probed by id (the server then has its key); a new one by its kind.
      if (editing !== null) request.provider = editing;
      else request.kind = kindSelect.getValue();
      if (!keyField.hidden && keyInput.value) request.api_key = keyInput.value;
      fetchButton.disabled = true;
      modelHint.classList.remove("error");
      modelHint.textContent = "Fetching models…";
      try {
        const models = await api.probeModels(request);
        modelHint.textContent = models.length ? `${models.length} models found.` : "The endpoint returned no models.";
      } catch (error) {
        modelHint.textContent = error.message;
        modelHint.classList.add("error");
      } finally {
        fetchButton.disabled = false;
      }
    });

    // The names a checklist lists: what the provider offers, then saved names it no longer lists.
    const modelNames = (listed, shown) => [...listed, ...(shown ?? []).filter((name) => !listed.includes(name))];

    // The checklist inside a provider's card; reused when the card is redrawn.
    function modelsFor(provider) {
      const known = modelSections.get(provider.id);
      if (known) known.refresh(provider);
      else modelSections.set(provider.id, modelSection(provider));
      return modelSections.get(provider.id).element;
    }

    // One provider's checklist. `saved` is what the server holds; changes autosave.
    // Its models load the first time it is opened.
    function modelSection(first) {
      let provider = first;
      const element = modelTemplate.content.firstElementChild.cloneNode(true);
      const form = element.querySelector("form");
      const part = (name) => element.querySelector(`[data-${name}]`);
      const list = part("list");
      const status = form.querySelector(".status");
      let listed = [];
      let saved = new Set();
      let loaded = false;
      let loading = false;
      let saving = false;

      const boxes = () => [...list.querySelectorAll("input")];
      const ticked = () => new Set(boxes().filter((box) => box.checked).map((box) => box.value));
      const isDirty = () => {
        const now = ticked();
        return now.size !== saved.size || [...now].some((name) => !saved.has(name));
      };

      function sync() {
        const all = boxes();
        part("summary").textContent = all.length ? `Models (${ticked().size} of ${all.length} shown)` : "Models";
      }

      const canList = () => kindOf(provider).can_list_models;

      function modelRow(name, checked = saved.has(name)) {
        const item = document.createElement("li");
        const label = document.createElement("label");
        const box = document.createElement("input");
        box.type = "checkbox";
        box.name = "model";
        box.value = name;
        box.checked = checked;
        label.append(box, name);
        if (canList() && !listed.includes(name)) label.append(badge("not listed", "The provider no longer lists this model.", true));
        item.append(label);
        return item;
      }

      // Shows the server's choice for this provider: null means every listed model.
      function show(shown) {
        saved = new Set(shown ?? listed);
        fillList(
          list,
          modelNames(listed, shown).map((name) => modelRow(name)),
          canList()
            ? "No models found. The provider may be unreachable or need a key."
            : "This provider cannot list models: add the model names you want.",
        );
        part("add-row").hidden = listed.length > 0;
        part("filter").value = "";
        sync();
      }

      async function load() {
        loading = true;
        status.textContent = "Loading models…";
        try {
          listed = await api.models(provider.id);
          loaded = true;
          show(provider.shown_models);
          status.textContent = "";
        } catch (error) {
          listed = [];
          show(provider.shown_models);
          status.textContent = error.message;
          status.classList.add("error");
        } finally {
          loading = false;
        }
      }

      // Select all / Deselect all act on the rows the filter leaves visible.
      function setVisible(checked) {
        for (const box of boxes()) if (!box.closest("li").hidden) box.checked = checked;
        status.textContent = "";
        sync();
        void autosave();
      }

      async function autosave() {
        const now = ticked();
        if (now.size === saved.size && [...now].every((name) => saved.has(name))) return;
        if (saving) {
          // A save is in progress; it will check again when it finishes.
          return;
        }
        saving = true;
        status.textContent = "Saving…";
        status.classList.remove("error");
        try {
          const everything = listed.length > 0 && listed.every((name) => now.has(name));
          const next = await api.setShownModels(provider.id, everything ? null : [...now]);
          // Refresh the whole provider list so the Agent tab's model picker sees the change.
          showProviders(next);
          // The checklist for this provider will be refreshed by showProviders via its refresh() method.
          provider = next.find((p) => p.id === provider.id) ?? provider;
          saved = new Set(provider.shown_models ?? listed);
          status.textContent = "Saved.";
          await onSaved?.();
        } catch (error) {
          status.textContent = error.message;
          status.classList.add("error");
        } finally {
          saving = false;
          // If more changes arrived while we were saving, run again.
          if (isDirty()) void autosave();
        }
      }

      element.addEventListener("toggle", () => {
        if (element.open && !loaded && !loading) void load();
      });
      part("filter").addEventListener("input", () => {
        const needle = part("filter").value.trim().toLowerCase();
        for (const box of boxes()) box.closest("li").hidden = !box.value.toLowerCase().includes(needle);
      });
      // Typed names (for providers that cannot list models) join the checklist, ticked.
      function addCustom() {
        const input = part("add-name");
        const name = input.value.trim();
        if (!name) return;
        const box = boxes().find((b) => b.value === name);
        if (box) box.checked = true;
        else {
          list.querySelector(".empty-row")?.remove();
          list.append(modelRow(name, true));
        }
        input.value = "";
        status.textContent = "";
        sync();
        void autosave();
      }
      part("add").addEventListener("click", addCustom);
      part("add-name").addEventListener("keydown", (event) => {
        if (event.key !== "Enter") return;
        event.preventDefault(); // Enter adds the name; it must not save the form
        addCustom();
      });
      part("all").addEventListener("click", () => setVisible(true));
      part("none").addEventListener("click", () => setVisible(false));
      list.addEventListener("change", () => {
        status.textContent = "";
        sync();
        void autosave();
      });

      return {
        element,
        isDirty,
        // The provider may have a new endpoint or key: unsaved ticks stay, otherwise reload when next needed.
        refresh(next) {
          provider = next;
          if (isDirty()) return;
          loaded = false;
          if (element.open) void load();
        },
      };
    }

    // ---- workspace folders
    const workspace = $("workspace-block");
    const pathInput = $("workspace-path");
    const entries = $("workspace-entries");
    const upButton = $("workspace-up");
    const addButton = $("workspace-add");
    let folders = { workspaces: [], default: null };
    let browsing = "";

    const baseName = (path) => path.replace(/\/+$/, "").split("/").pop() || "/";

    function savedRow(path) {
      const isDefault = path === folders.default;
      const item = document.createElement("li");
      item.className = "folder-row";
      const info = document.createElement("div");
      info.className = "folder-info";
      const name = document.createElement("strong");
      name.textContent = baseName(path);
      if (isDefault) name.append(badge("default"));
      const full = document.createElement("span");
      full.textContent = path;
      info.append(name, full);
      item.append(info);
      if (!isDefault) item.append(folderAction("Make default", () => api.setDefaultWorkspace(path), "Default folder updated."));
      item.append(folderAction("Remove", () => api.removeWorkspace(path), "Folder removed."));
      return item;
    }

    const folderAction = (label, request, done) => actionButton(label, () => change(request, done));

    function showFolders(next) {
      folders = next;
      fillList($("workspace-saved"), folders.workspaces.map(savedRow), "No folders");
      addButton.disabled = !browsing || folders.workspaces.includes(browsing);
    }

    // Applies one change to the saved list, then tells the chat view to reload its folders.
    async function change(request, done) {
      say(workspace, "Saving…");
      await attempt(workspace, async () => {
        showFolders(await request());
        await onSaved?.();
        say(workspace, done);
      });
    }

    function folderRow(path, entry) {
      const item = document.createElement("li");
      if (!entry.directory) {
        item.className = "file";
        item.textContent = entry.name;
        return item;
      }
      const button = document.createElement("button");
      button.type = "button";
      button.textContent = `▸ ${entry.name}`;
      button.addEventListener("click", () => browse(`${path.replace(/\/$/, "")}/${entry.name}`));
      item.append(button);
      return item;
    }

    async function browse(path) {
      await attempt(workspace, async () => {
        const listing = await api.browse(path);
        browsing = listing.path;
        pathInput.value = browsing;
        fillList(entries, listing.entries.map((entry) => folderRow(browsing, entry)), "Empty folder.");
        upButton.disabled = browsing === "/";
        addButton.disabled = folders.workspaces.includes(browsing);
        say(workspace, "");
      });
    }

    $("workspace-open").addEventListener("submit", (event) => {
      event.preventDefault();
      void browse(pathInput.value.trim());
    });

    upButton.addEventListener("click", () => browse(browsing.replace(/\/[^/]+\/?$/, "") || "/"));

    // The folder picker only exists while a folder is being added.
    const browser = $("workspace-browser");
    const closeBrowser = () => {
      browser.hidden = true;
      $("workspace-new").hidden = false;
    };
    $("workspace-new").addEventListener("click", () => {
      browser.hidden = false;
      $("workspace-new").hidden = true;
      void browse(folders.default || "~");
    });
    $("workspace-cancel").addEventListener("click", closeBrowser);

    addButton.addEventListener("click", async () => {
      await change(() => api.addWorkspace(browsing), "Folder added.");
      closeBrowser();
    });

    // ---- agent: the model new chats start with, and how the agent behaves
    // The default is a provider and one of its models, since two providers may serve the same
    // name. New chats use the default provider, so choosing here sets both.
    const modelForm = $("model-form");
    const choiceOf = (provider, name) => JSON.stringify([provider, name]);
    let modelSaving = false;
    let modelSavedChoice = "";
    const modelStatus = modelForm.querySelector(".status");

    const modelPicker = zroDropdown.create({
      label: "Default model",
      placeholder: "Choose a model",
      onChange: (value) => {
        const field = modelForm.elements.choice;
        field.value = value;
        field.dispatchEvent(new Event("input", { bubbles: true }));
      },
    });
    $("model-dropdown").replaceWith(modelPicker.element);

    // Autosave the default model when the picker changes.
    modelForm.elements.choice.addEventListener("input", async () => {
      const choice = modelForm.elements.choice.value;
      if (choice === modelSavedChoice || modelSaving) return;
      modelSaving = true;
      modelStatus.textContent = "Saving…";
      modelStatus.classList.remove("error");
      try {
        const [provider, name] = JSON.parse(choice);
        if (!providers.find((p) => p.id === provider)?.default) await api.makeDefaultProvider(provider);
        await api.saveConfig({ model: name });
        modelSavedChoice = choice;
        showProviders(await api.providers());
        modelStatus.textContent = "Saved.";
        await onSaved?.();
      } catch (error) {
        modelStatus.textContent = error.message;
        modelStatus.classList.add("error");
      } finally {
        modelSaving = false;
      }
    });

    // Every provider's models, as the chat's picker offers them. The list fills as each
    // provider answers; one that cannot be reached offers the names its owner listed.
    async function suggestModels() {
      const saved = (await api.config()).model;
      const current = providers.find((p) => p.default)?.id ?? "";
      const choice = choiceOf(current, saved);
      if (modelForm.elements.choice.value !== choice) {
        modelForm.elements.choice.value = choice;
        modelSavedChoice = choice;
        modelPicker.setValue(choice);
      }
      const lists = {};
      const offer = () =>
        modelPicker.setOptions(
          providers.map((p) => {
            const listed = lists[p.id] ?? [];
            const names = listed.length
              ? listed.filter((name) => !Array.isArray(p.shown_models) || p.shown_models.includes(name))
              : (p.shown_models ?? []);
            const all = p.id === current && saved && !names.includes(saved) ? [...names, saved] : names;
            return { group: p.name, options: all.map((name) => ({ value: choiceOf(p.id, name), label: name })) };
          }),
        );
      offer();
      await Promise.all(
        providers.map(async (p) => {
          lists[p.id] = await api.models(p.id).catch(() => []);
          offer();
        }),
      );
    }

    const agentForm = $("agent-form");
    const instructions = $("agent-instructions");
    const agent = bindForm(
      agentForm,
      async (values, fill) => {
        await api.saveMainAgent(values);
        fill(await api.mainAgent());
      },
      () => {
        // Code points, like the backend's chars().count(); maxlength would count UTF-16 units.
        const length = [...instructions.value].length;
        $("agent-count").textContent = `${length.toLocaleString("en")} / ${LIMIT.toLocaleString("en")} characters`;
        instructions.setCustomValidity(length > LIMIT ? `At most ${LIMIT.toLocaleString("en")} characters.` : "");
      },
    );

    $("agent-reset").addEventListener("click", () =>
      attempt(agentForm, async () => {
        agent.set(await api.agentDefaults());
        say(agentForm, "Defaults loaded. Save to keep them.");
      }),
    );

    // ---- modules: one card per module with the tools it brings, then the core tools
    const moduleBlock = $("modules-block");
    const reloadButton = $("reload-modules");

    const DEFERRED_HINT = "Not listed up front: the model finds it with tool_search and runs it with use_tool.";
    const WORKSPACE_HINT = "Needs a workspace folder to be set.";

    // A module's page opens inside the app, where the sidebar opens it too.
    function pageLink(page) {
      return actionButton(page.title, () => {
        leave();
        onPage?.(page.url);
      });
    }

    // Kind badge for the module header.
    function kindBadge(kind) {
      const labels = {
        lua: "Lua",
        python: "Python",
        typescript: "TypeScript",
        javascript: "JavaScript",
        binary: "Binary",
      };
      return badge(labels[kind] ?? kind, `Module kind: ${kind}`);
    }

    // Tool row with deferred/workspace badges. Handles both ToolScope (from api.tools)
    // and ToolSummary (from module.tools in ModuleSummary).
    function toolRow(tool) {
      const badges = [];
      if (tool.deferred) badges.push(badge("deferred", DEFERRED_HINT));
      if (tool.workspace) badges.push(badge("workspace", WORKSPACE_HINT));
      return row(tool.name, tool.description ?? "", badges);
    }

    function moduleCard(module) {
      const item = document.createElement("li");
      item.className = "module-card";

      // Header: name on top row, badges (kind, hooks, instructions) on second row.
      const head = document.createElement("div");
      head.className = "module-head";

      const nameRow = document.createElement("div");
      nameRow.className = "module-name-row";
      const name = document.createElement("strong");
      name.textContent = module.name;
      nameRow.append(name);

      const badgeRow = document.createElement("div");
      badgeRow.className = "module-badge-row";
      const badges = [
        kindBadge(module.kind),
        ...module.hooks.map((hook) => badge(hook, "", true)),
      ];
      if (module.has_instructions) {
        badges.push(badge("instructions", "Adds to or replaces the agent's instructions."));
      }
      badgeRow.append(...badges);

      head.append(nameRow, badgeRow);
      item.append(head);

      // Pages: always show the section, even if empty.
      if (module.pages.length) {
        const pageList = document.createElement("ul");
        pageList.className = "list";
        pageList.replaceChildren(...module.pages.map((page) => row(page.title, "", [pageLink(page)])));
        item.append(fold(module.name, `Pages (${module.pages.length})`, pageList));
      } else {
        const empty = document.createElement("ul");
        empty.className = "list";
        empty.replaceChildren(row("No pages", ""));
        item.append(fold(module.name, "Pages", empty));
      }

      // Tools: always show the section, using the module's own tool summaries.
      const tools = module.tools;
      const toolList = document.createElement("ul");
      toolList.className = "list";
      if (tools.length) {
        toolList.replaceChildren(...tools.map(toolRow));
      } else {
        toolList.replaceChildren(row("No tools", ""));
      }
      item.append(fold(module.name, `Tools (${tools.length})`, toolList));

      // Files: always show the section. Lua modules get the editable file list;
      // other modules show a placeholder.
      if (module.lua) {
        item.append(fold(module.name, "Files", scriptList(module.name)));
      } else {
        const placeholder = document.createElement("ul");
        placeholder.className = "list";
        placeholder.replaceChildren(row("Not editable", "Only Lua modules expose their scripts for editing."));
        item.append(fold(module.name, "Files", placeholder));
      }

      return item;
    }

    // What was unfolded stays so when the cards are drawn again (a restore, a reload).
    const unfolded = new Set();
    function fold(module, label, content) {
      const key = `${module}/${label.split(" ")[0]}`;
      const details = document.createElement("details");
      details.open = unfolded.has(key);
      details.addEventListener("toggle", () => (details.open ? unfolded.add(key) : unfolded.delete(key)));
      const summary = document.createElement("summary");
      summary.textContent = label;
      details.append(summary, content);
      return details;
    }

    // A Lua module's files, with the way back from a change. It needs no agent tool to work.
    function scriptList(module) {
      const list = document.createElement("ul");
      list.className = "list";
      const restore = async (file, version) => {
        if (!window.confirm(`Restore ${file}? The current version is kept in its history.`)) return;
        await attempt(moduleBlock, async () => {
          await api.restoreScript(module, file, version);
          await loadTools();
          say(moduleBlock, `Restored ${file}.`);
        });
      };
      void attempt(moduleBlock, async () => {
        const scripts = await api.scripts(module);
        list.replaceChildren(
          ...scripts.map((script) => {
            const extras = script.changed ? [badge("changed", "Differs from the copy that shipped.")] : [];
            if (script.changed) extras.push(actionButton("Restore shipped", () => restore(script.file, "pristine")));
            if (script.versions.length) extras.push(actionButton("Undo last change", () => restore(script.file, script.versions[0])));
            return row(script.file, "", extras);
          }),
        );
      });
      return list;
    }

    function showTools(toolList, loaded) {
      fillList($("builtin-list"), toolList.filter((tool) => tool.source === "built-in").map(toolRow), "No core tools.");
      const empty = "No modules";
      fillList($("module-list"), loaded.modules.map(moduleCard), empty);
    }

    const loadTools = () =>
      attempt(moduleBlock, async () => showTools(...(await Promise.all([api.tools(), api.modules()]))));

    reloadButton.addEventListener("click", async () => {
      reloadButton.disabled = true;
      say(moduleBlock, "Reloading…");
      // Rebuilding an agent starts processes, so this can take a moment.
      await attempt(moduleBlock, async () => {
        const loaded = await api.reloadModules();
        showTools(await api.tools(), loaded);
        await onSaved?.();
        say(moduleBlock, `Loaded ${loaded.modules.length} modules, ${loaded.tools.length} tools.`);
      });
      reloadButton.disabled = false;
    });

    // ---- page chrome
    const tabs = [...root.querySelectorAll("[data-tab]")];
    function openTab(id) {
      if (!tabs.some((tab) => tab.dataset.tab === id)) id = tabs[0].dataset.tab;
      for (const tab of tabs) {
        const active = tab.dataset.tab === id;
        tab.setAttribute("aria-selected", active);
        tab.tabIndex = active ? 0 : -1;
        $(tab.dataset.tab).hidden = !active;
      }
      localStorage.setItem(TAB_KEY, id);
    }
    root.querySelector(".tabs").addEventListener("click", (event) => {
      const id = event.target.dataset?.tab;
      if (id) openTab(id);
    });
    // Arrow keys move between tabs, as in any tab bar.
    root.querySelector(".tabs").addEventListener("keydown", (event) => {
      const step = { ArrowDown: 1, ArrowRight: 1, ArrowUp: -1, ArrowLeft: -1 }[event.key];
      if (!step) return;
      event.preventDefault();
      const next = tabs[(tabs.indexOf(document.activeElement) + step + tabs.length) % tabs.length];
      openTab(next.dataset.tab);
      next.focus();
    });
    openTab(localStorage.getItem(TAB_KEY));

    const unsaved = () => {
    const choice = modelForm.elements.choice.value;
    const modelDirty = choice !== modelSavedChoice;
    return modelDirty || agent.isDirty() || [...modelSections.values()].some((section) => section.isDirty());
  };

    // Every way out comes through here, so edits are not lost by a stray Escape.
    function leave() {
      if (unsaved() && !window.confirm("Close settings and discard the unsaved changes?")) return;
      onClose();
    }
    $("close-settings").addEventListener("click", leave);
    root.addEventListener("cancel", (event) => {
      event.preventDefault();
      leave();
    });
    // The browser may close a dialog on its own (a second Escape); the address must follow.
    root.addEventListener("close", () => onClose());

    window.addEventListener("beforeunload", (event) => {
      if (unsaved()) event.preventDefault();
    });

    return {
      root,
      leave,
      async show() {
        await Promise.all([
          attempt(providerBar, async () => {
            kinds = await api.providerKinds().catch(() => kinds);
            showProviders(await api.providers());
          }),
          attempt(workspace, async () => showFolders(await api.workspaces())),
          attempt(agentForm, async () => agent.fill(await api.mainAgent())),
          loadTools(),
        ]);
        closeBrowser();
      },
    };
  }

  return { create };
})();
