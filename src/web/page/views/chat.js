// Chat view: a rail of saved chats beside one transcript.
const zroChat = (() => {
  const STORAGE_KEY = "zro.session";
  const NO_MODELS = { value: "", label: "no models", disabled: true };

  // A model option's value names its provider too, since two providers may serve the same model.
  const modelValue = (provider, model) => `${provider}\n${model}`;
  const parseModel = (value) => {
    const [provider, model] = value.split("\n");
    return { provider, model };
  };

  async function create() {
    const { api, followTurn } = zroApi;
    const { render } = zroMarkdown;
    const root = await zroFragments.load("chat");

    const $ = (id) => root.querySelector(`#${id}`);
    const chatList = $("chat-list");
    const turns = $("turns");
    const transcript = $("transcript");
    const composer = $("composer");
    const composerBox = $("composer-box");
    const pageList = $("page-list");
    const send = $("send");
    const stop = $("stop-reply");
    const modelSelect = zroDropdown.create({ label: "Model", placeholder: "Model", onChange: (value) => (picked = value) });
    const folderSelect = zroDropdown.create({ label: "Folder", placeholder: "No folder", onChange: changeFolder });
    $("model-select").replaceWith(modelSelect.element);
    $("workspace-select").replaceWith(folderSelect.element);

    let sessionId = localStorage.getItem(STORAGE_KEY);
    let sessions = [];
    let folders = [];
    let providers = [];
    let modelLists = {}; // provider id -> model names
    let defaultModel = ""; // what a new chat starts with
    // A choice made in the picker that the chat has not saved yet (that happens after its turn).
    let picked = null;
    // Bumped whenever the transcript is rebuilt, so an older follower stops writing to it.
    let run = 0;
    let pages = []; // module pages for the rail
    let openPage = null; // url of the module page standing in for the chat, if any
    let frame = null;

    function remember(id) {
      sessionId = id;
      if (id) localStorage.setItem(STORAGE_KEY, id);
      else localStorage.removeItem(STORAGE_KEY);
    }

    function renderList() {
      chatList.replaceChildren();
      if (!sessions.length) {
        const empty = document.createElement("p");
        empty.textContent = "No chats yet.";
        chatList.append(empty);
        return;
      }
      for (const session of sessions) {
        const row = document.createElement("div");
        row.className = session.id === sessionId ? "chat-row active" : "chat-row";

        const open = document.createElement("button");
        open.className = "chat-open";
        open.dataset.id = session.id;
        const title = document.createElement("span");
        title.className = "chat-title";
        title.textContent = session.title;
        const meta = document.createElement("small");
        meta.textContent = `${session.message_count} message${session.message_count === 1 ? "" : "s"}`;
        open.append(title, meta);

        const rename = document.createElement("button");
        rename.dataset.action = "rename";
        rename.dataset.id = session.id;
        rename.title = "Rename";
        rename.textContent = "✎";

        const remove = document.createElement("button");
        remove.dataset.action = "delete";
        remove.dataset.id = session.id;
        remove.title = "Delete";
        remove.textContent = "×";

        row.append(open, rename, remove);
        chatList.append(row);
      }
    }

    function renderPages() {
      pageList.hidden = !pages.length;
      pageList.replaceChildren(
        ...pages.map((page) => {
          const button = document.createElement("button");
          button.className = page.url === openPage ? "page-open active" : "page-open";
          button.dataset.url = page.url;
          button.title = page.module;
          button.textContent = page.title;
          return button;
        }),
      );
    }

    // The chat stays in the DOM, only hidden, so a running turn keeps writing into it.
    function setPage(url) {
      openPage = url;
      frame?.remove();
      frame = null;
      transcript.hidden = composerBox.hidden = Boolean(url);
      if (url) {
        frame = document.createElement("iframe");
        frame.className = "module-frame";
        frame.title = pages.find((page) => page.url === url).title;
        frame.src = url;
        transcript.after(frame);
      }
      renderPages();
    }

    async function loadPages() {
      try {
        const { modules } = await api.modules();
        pages = modules.flatMap((module) => module.pages.map((page) => ({ ...page, module: module.name })));
      } catch (error) {
        console.warn("module pages unavailable", error);
        return;
      }
      if (openPage && !pages.some((page) => page.url === openPage)) setPage(null);
      else renderPages();
    }

    function renderTitle() {
      const current = sessions.find((s) => s.id === sessionId);
      document.title = current ? `${current.title} · zro` : "zro";
    }

    // Folder name, with its parent too when another saved folder shares the name.
    function folderLabel(path, paths) {
      const parts = path.split(/[\\/]/).filter(Boolean);
      const name = parts.at(-1) ?? path;
      const shared = paths.filter((other) => other.split(/[\\/]/).filter(Boolean).at(-1) === name).length > 1;
      return shared && parts.length > 1 ? `${parts.at(-2)}/${name}` : name;
    }

    // Always shows the current chat's folder, even one that is no longer in the saved list.
    function renderWorkspace() {
      const current = sessions.find((s) => s.id === sessionId)?.workspace ?? "";
      const paths = current && !folders.includes(current) ? [...folders, current] : folders;
      folderSelect.setOptions([
        { value: "", label: "No folder" },
        ...paths.map((path) => ({ value: path, label: folderLabel(path, paths), title: path })),
      ]);
      folderSelect.setValue(current);
    }

    async function loadFolders() {
      try {
        folders = (await api.workspaces()).workspaces;
      } catch (error) {
        console.warn("folder list unavailable", error);
      }
      renderWorkspace();
    }

    // The chat's own provider and model; a new or old chat falls back to the defaults.
    function currentChoice() {
      const session = sessions.find((s) => s.id === sessionId);
      const provider = session?.provider || providers.find((p) => p.default)?.id || "";
      return picked ?? modelValue(provider, session?.model || defaultModel);
    }

    // One group per provider, each with its models; the current model is added if the list lacks it.
    function renderModels() {
      const choice = currentChoice();
      const now = parseModel(choice);
      modelSelect.setOptions(
        providers.map((p) => {
          // shown_models null offers everything the provider lists; the chat's own model stays regardless.
          const listed = modelLists[p.id] ?? [];
          // A provider that lists nothing offers the names its owner typed in.
          const names = listed.length
            ? listed.filter((m) => !Array.isArray(p.shown_models) || p.shown_models.includes(m))
            : (p.shown_models ?? []);
          const shown = p.id === now.provider && now.model && !names.includes(now.model) ? [...names, now.model] : names;
          return {
            group: p.name + (p.default ? " (default)" : "") + (p.auth === "oauth" && !p.signed_in ? " (signed out)" : ""),
            options: shown.length ? shown.map((m) => ({ value: modelValue(p.id, m), label: m })) : [NO_MODELS],
          };
        }),
      );
      modelSelect.setValue(choice);
    }

    async function loadModelList(provider) {
      modelLists[provider.id] = await api.models(provider.id).catch(() => []);
      renderModels();
    }

    // The providers show at once; each one's models fill in as they arrive.
    async function loadModels() {
      try {
        [providers, { model: defaultModel }] = await Promise.all([api.providers(), api.config()]);
      } catch (error) {
        console.warn("providers unavailable", error);
        return;
      }
      modelLists = {};
      renderModels();
      await Promise.all(providers.map(loadModelList));
    }

    async function changeFolder() {
      if (!sessionId) return;
      try {
        await api.setChatWorkspace(sessionId, folderSelect.getValue());
        await loadSessions();
      } catch (error) {
        window.alert(error.message);
        renderWorkspace();
      }
    }

    function bubble() {
      const article = document.createElement("article");
      article.className = "turn";
      const inner = document.createElement("div");
      inner.className = "turn-inner";
      const body = document.createElement("div");
      body.className = "prose";
      inner.append(body);
      article.append(inner);
      return { article, inner, body };
    }

    // A tool call is a footnote, not an answer: one dim line above the bubble. Once it has a
    // result the line opens to show it.
    function toolNote(content, result) {
      const [name, ...rest] = content.split(" ");
      const note = document.createElement("details");
      note.className = "turn-note";
      const line = document.createElement("summary");
      const tool = document.createElement("code");
      tool.textContent = name;
      const args = document.createElement("span");
      args.textContent = rest.join(" ");
      line.append(tool, args);
      note.append(line);
      if (result) setToolResult(note, result);
      return note;
    }

    function setToolResult(note, result) {
      note.classList.add("has-result");
      const out = document.createElement("pre");
      out.className = "turn-result";
      out.textContent = result;
      note.append(out);
    }

    // The call sits at the top of the bubble it produced, like a header line.
    function turnElement(role, content, notes = []) {
      const article = document.createElement("article");
      article.className = role === "user" ? "turn user" : "turn";
      const inner = document.createElement("div");
      inner.className = "turn-inner";
      inner.append(...notes.map((note) => toolNote(note.content, note.result)));
      const body = document.createElement("div");
      body.className = "prose";
      if (role === "user" || content.startsWith("Error: ")) body.textContent = content;
      else body.innerHTML = render(content);
      inner.append(body);
      article.append(inner);
      return article;
    }

    function nearBottom() {
      return transcript.scrollHeight - transcript.scrollTop - transcript.clientHeight < 120;
    }

    function scrollDown(force = false) {
      if (force || nearBottom()) transcript.scrollTop = transcript.scrollHeight;
    }

    // Tool rows belong to the answer that follows them, so they travel with it.
    function renderThread(messages) {
      const parts = [];
      let notes = [];
      for (const message of messages) {
        if (message.role === "tool") {
          notes.push({ content: message.content });
          continue;
        }
        if (message.role === "result") {
          if (notes.length) notes[notes.length - 1].result = message.content;
          continue;
        }
        parts.push(turnElement(message.role, message.content, notes));
        notes = [];
      }
      return parts;
    }

    function renderMessages(messages) {
      turns.replaceChildren(...renderThread(messages));
      $("empty-state").hidden = messages.length > 0;
      scrollDown(true);
    }

    async function loadSessions() {
      sessions = await api.sessions();
      if (sessionId && !sessions.some((s) => s.id === sessionId)) remember(null);
      renderList();
      renderTitle();
      renderWorkspace();
      renderModels();
    }

    // Shows a chat from the server. If a turn is still running there (this tab started it,
    // another tab did, or the page was refreshed), follows it from its start.
    async function openSession(id) {
      const token = ++run;
      picked = null;
      remember(id);
      const { messages, running, context } = await api.messages(id);
      if (token !== run) return;
      renderMessages(messages);
      renderContext(context);
      setBusy(running);
      renderList();
      renderTitle();
      renderWorkspace();
      renderModels();
      composer.focus();
      if (running) await follow(id, token);
    }

    async function startEmptySession() {
      const { session_id: id } = await api.newSession();
      picked = null;
      remember(id);
      await loadSessions();
      renderMessages([]);
      renderContext(null);
      composer.focus();
      return id;
    }

    async function ensureSession() {
      if (sessionId) return sessionId;
      const first = sessions[0];
      if (first) {
        await openSession(first.id);
        return first.id;
      }
      return startEmptySession();
    }

    function setBusy(busy) {
      send.disabled = busy;
      stop.hidden = !busy;
      $("compact").disabled = busy;
    }

    // "12.3k / 200k": how much of the model's context the chat fills. Warns near the point it compacts itself.
    function renderContext(usage) {
      const label = $("context");
      label.hidden = $("compact").hidden = !usage;
      if (!usage) return;
      const short = (n) =>
        n >= 1_000_000
          ? `${+(n / 1_000_000).toFixed(1)}M`
          : n >= 1000
            ? `${+(n / 1000).toFixed(1)}k`
            : `${n}`;
      const percent = Math.round((usage.used / usage.window) * 100);
      label.textContent = `${short(usage.used)} / ${short(usage.window)}`;
      label.title = `${percent}% of the context is used; the chat compacts itself at 80%`;
      label.classList.toggle("warn", percent >= 80);
    }

    // Shrink to nothing, measure the wrapped text, then cap it so the transcript keeps its room.
    function autosize() {
      composer.style.height = "0";
      composer.style.height = `${Math.min(composer.scrollHeight, 200)}px`;
    }

    // Writes a running turn into the transcript as its events arrive.
    async function follow(id, token) {
      const reply = bubble();
      reply.body.classList.add("caret");
      reply.body.textContent = "…";
      let text = "";
      let failed = false;
      let started = false;
      const liveNotes = new Map();
      setBusy(true);
      try {
        for await (const event of followTurn(id)) {
          if (token !== run) return;
          if (event.type === "user") {
            started = true;
            turns.append(turnElement("user", event.data), reply.article);
            $("empty-state").hidden = true;
          } else if (event.type === "tool") {
            // The call lands at the top of the bubble that is being written.
            const note = toolNote(`${event.data.name} ${event.data.args}`);
            liveNotes.set(event.data.id, note);
            reply.inner.insertBefore(note, reply.body);
          } else if (event.type === "tool_result") {
            const note = liveNotes.get(event.data.id);
            if (note) setToolResult(note, event.data.result);
          } else if (event.type === "usage" || event.type === "compacted") {
            renderContext(event.data);
          } else if (event.type === "delta") {
            text += event.data;
            reply.body.innerHTML = render(text);
          } else if (event.type === "error") {
            failed = true;
            text = text ? `${text}\n\nError: ${event.data}` : `Error: ${event.data}`;
            reply.body.textContent = text;
          }
          scrollDown();
        }
      } catch (error) {
        failed = true;
        text = text || `Error: ${error.message}`;
        reply.body.textContent = text;
      } finally {
        if (token === run && !started) {
          // Nothing to follow: the turn ended before we got to it, so it is already saved.
          setBusy(false);
          await openSession(id).catch(() => {});
        } else if (token === run) {
          reply.body.classList.remove("caret");
          if (!text) {
            failed = true;
            reply.body.textContent = "Error: the reply was empty.";
          } else if (!failed) {
            reply.body.innerHTML = render(text);
          }
          if (failed) reply.body.classList.add("error");
          setBusy(false);
          await loadSessions();
        }
      }
    }

    // ---- commands: a message starting with `/`. `compact` is the app's own; the rest come from
    // modules, which act on the message when it is sent.
    const COMPACT = { name: "compact", description: "Replace this chat's history with a summary" };
    const slash = $("slash");
    let offered = null; // what the open menu chooses from
    let shown = [];
    let active = 0;

    function closeSlash() {
      slash.hidden = true;
      offered = null;
      composer.removeAttribute("aria-activedescendant");
    }

    function renderSlash() {
      slash.replaceChildren(
        ...shown.map((command, index) => {
          const item = document.createElement("li");
          item.id = `slash-${index}`;
          item.role = "option";
          item.setAttribute("aria-selected", index === active);
          const name = document.createElement("strong");
          name.textContent = `/${command.name}`;
          const about = document.createElement("span");
          about.textContent = command.description;
          item.append(name, about);
          // Keeps the focus, and so the menu, until the click lands.
          item.addEventListener("mousedown", (event) => event.preventDefault());
          item.addEventListener("click", () => choose(command));
          return item;
        }),
      );
      composer.setAttribute("aria-activedescendant", `slash-${active}`);
      slash.children[active]?.scrollIntoView({ block: "nearest" });
    }

    async function updateSlash() {
      const typed = () => composer.value.match(/^\/([\w-]*)$/)?.[1];
      if (typed() === undefined) return closeSlash();
      // Asked each time the menu opens: skills can be added at any moment.
      offered ??= (sessionId ? api.commands(sessionId).catch(() => []) : Promise.resolve([])).then((found) => [COMPACT, ...found]);
      const commands = await offered;
      const prefix = typed();
      if (prefix === undefined) return;
      shown = commands.filter((command) => command.name.startsWith(prefix));
      active = 0;
      slash.hidden = !shown.length;
      renderSlash();
    }

    function choose(command) {
      closeSlash();
      composer.value = command === COMPACT ? "" : `/${command.name} `;
      autosize();
      composer.focus();
      if (command === COMPACT) void compact();
    }

    // The menu's keys; true when the key was its.
    function slashKey(event) {
      if (slash.hidden) return false;
      const step = { ArrowDown: 1, ArrowUp: -1 }[event.key];
      if (step) {
        active = (active + step + shown.length) % shown.length;
        renderSlash();
      } else if (event.key === "Tab" || (event.key === "Enter" && !event.shiftKey)) {
        choose(shown[active]);
      } else if (event.key === "Escape") {
        closeSlash();
      } else {
        return false;
      }
      event.preventDefault();
      return true;
    }

    async function submit() {
      const text = composer.value.trim();
      if (!text || send.disabled) return;
      closeSlash();
      if (text === "/compact") {
        composer.value = "";
        autosize();
        return compact();
      }
      const { provider, model } = parseModel(currentChoice());
      const target = await ensureSession();
      composer.value = "";
      autosize();
      try {
        await api.send({ session_id: target, message: text, provider: provider || undefined, model: model || undefined });
        picked = null;
      } catch (error) {
        // Most often the chat is already answering elsewhere: keep the text and show that turn.
        composer.value = text;
        autosize();
        window.alert(error.message);
        await openSession(target);
        return;
      }
      await follow(target, ++run);
    }

    async function compact() {
      if (!sessionId || send.disabled) return;
      const id = sessionId;
      const button = $("compact");
      button.disabled = true;
      button.textContent = "Compacting…";
      try {
        await api.compact(id);
        await openSession(id);
      } catch (error) {
        window.alert(error.message);
      } finally {
        button.textContent = "Compact";
        button.disabled = send.disabled;
      }
    }

    async function cancel() {
      if (!send.disabled || !sessionId) return;
      await api.cancel(sessionId).catch(() => {});
    }

    function wire() {
      void loadModels();
      void loadFolders();
      void loadPages();

      $("compact").addEventListener("click", compact);

      chatList.addEventListener("click", async (event) => {
        const button = event.target.closest("button");
        if (!button) return;
        const { id, action } = button.dataset;
        if (action === "rename") {
          const current = sessions.find((s) => s.id === id)?.title ?? "";
          const title = window.prompt("Rename chat", current);
          if (title?.trim()) {
            await api.rename(id, title.trim());
            await loadSessions();
          }
          return;
        }
        if (action === "delete") {
          if (!window.confirm("Delete this chat?")) return;
          await api.remove(id);
          if (id === sessionId) {
            remember(null);
            await loadSessions();
            await ensureSession();
          } else {
            await loadSessions();
          }
          return;
        }
        if (!id) return;
        setPage(null);
        await openSession(id);
      });

      pageList.addEventListener("click", (event) => {
        const button = event.target.closest("button");
        if (button) setPage(button.dataset.url);
      });
      $("new-chat").addEventListener("click", () => {
        setPage(null);
        return startEmptySession();
      });
      $("open-settings").addEventListener("click", () => {
        location.hash = "#settings";
      });
      // A hidden tab may have lost its connection or missed another tab's turn.
      document.addEventListener("visibilitychange", () => {
        if (!document.hidden && sessionId && !root.hidden) void openSession(sessionId);
      });
      send.addEventListener("click", submit);
      stop.addEventListener("click", cancel);
      composer.addEventListener("input", autosize);
      composer.addEventListener("input", () => void updateSlash());
      composer.addEventListener("blur", closeSlash);
      composer.addEventListener("keydown", (event) => {
        if (slashKey(event)) return;
        if (event.key === "Enter" && !event.shiftKey) {
          event.preventDefault();
          submit();
        }
      });
    }

    return {
      root,
      wire,
      openPage: setPage,
      async show() {
        await loadSessions();
        if (!sessionId) await ensureSession();
        else await openSession(sessionId);
      },
      async refreshWorkspace() {
        await Promise.all([loadModels(), loadFolders(), loadSessions(), loadPages()]);
      },
    };
  }

  return { create };
})();
