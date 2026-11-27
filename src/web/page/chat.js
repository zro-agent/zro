// The chat view: a rail of saved chats beside one transcript.
const zroChat = (() => {
  const STORAGE_KEY = "zro.session";
  const SUGGESTIONS = [
    "What is in this folder?",
    "Run the tests",
    "Summarise the README",
    "Create notes.md with a short plan",
  ];

  const { api, streamReply } = zroApi;
  const { render } = zroMarkdown;

  function create() {
    const root = document.createElement("section");
    root.id = "view-chat";
    root.style.cssText = "display:flex;flex:1;min-height:0";
    root.innerHTML = `
      <aside class="rail">
        <div class="rail-top">
          <button id="new-chat" class="btn btn-primary btn-sm" style="width:100%;text-align:left">+ New chat</button>
        </div>
        <div class="rail-label">Chats</div>
        <nav id="chat-list" class="chat-list" aria-label="Chats"></nav>
        <div class="rail-foot">
          <button id="open-settings" class="btn btn-ghost btn-sm" style="width:100%;text-align:left">Settings</button>
        </div>
      </aside>
      <div class="main">
        <header class="top">
          <h1 id="chat-title">New chat</h1>
          <span id="workspace-chip" class="chip" title="Workspace">▸ <span id="workspace-name">no folder</span></span>
          <div class="top-right">
            <select id="model-select" class="select" aria-label="Model"></select>
            <span class="dot" title="connected"></span>
          </div>
        </header>
        <div id="transcript" class="scroll" aria-live="polite">
          <div id="empty-state" class="empty">
            <h2>zro</h2>
            <p>One agent, four tools, one folder. Ask it to read, run, edit or write inside the workspace.</p>
            <div id="empty-chips" class="chips"></div>
          </div>
          <div id="turns"></div>
        </div>
        <div class="composer-wrap">
          <div class="composer">
            <textarea id="composer" rows="1" placeholder="Ask, or describe a task…"></textarea>
            <div class="composer-actions">
              <span class="composer-hint">Enter to send · Shift+Enter for a new line</span>
              <span class="spacer"></span>
              <button id="stop-reply" class="btn btn-xs hidden">Stop</button>
              <button id="send" class="btn btn-primary btn-xs">Send</button>
            </div>
          </div>
        </div>
      </div>`;

    const $ = (id) => root.querySelector(`#${id}`);
    const chatList = $("chat-list");
    const turns = $("turns");
    const transcript = $("transcript");
    const composer = $("composer");
    const send = $("send");
    const stop = $("stop-reply");
    const modelSelect = $("model-select");

    let sessionId = localStorage.getItem(STORAGE_KEY);
    let sessions = [];
    let streaming = null;
    let draft = null;

    function remember(id) {
      sessionId = id;
      if (id) localStorage.setItem(STORAGE_KEY, id);
      else localStorage.removeItem(STORAGE_KEY);
    }

    function renderList() {
      chatList.replaceChildren();
      if (!sessions.length) {
        const empty = document.createElement("p");
        empty.className = "rail-empty";
        empty.textContent = "No chats yet.";
        chatList.append(empty);
        return;
      }
      for (const session of sessions) {
        const row = document.createElement("div");
        row.className = `chat-row${session.id === sessionId ? " active" : ""}`;

        const open = document.createElement("button");
        open.className = "chat-open";
        open.dataset.id = session.id;
        const title = document.createElement("span");
        title.className = "chat-title";
        title.textContent = session.title;
        const meta = document.createElement("span");
        meta.className = "chat-meta";
        meta.textContent = `${session.message_count} message${session.message_count === 1 ? "" : "s"}`;
        open.append(title, meta);

        const actions = document.createElement("div");
        actions.className = "chat-actions";
        const rename = document.createElement("button");
        rename.className = "btn btn-ghost btn-xs";
        rename.dataset.action = "rename";
        rename.dataset.id = session.id;
        rename.title = "Rename";
        rename.textContent = "✎";
        const remove = document.createElement("button");
        remove.className = "btn btn-ghost btn-xs btn-danger";
        remove.dataset.action = "delete";
        remove.dataset.id = session.id;
        remove.title = "Delete";
        remove.textContent = "×";
        actions.append(rename, remove);

        row.append(open, actions);
        chatList.append(row);
      }
    }

    function renderTitle() {
      const current = sessions.find((s) => s.id === sessionId);
      $("chat-title").textContent = current ? current.title : "New chat";
      document.title = current ? `${current.title} · zro` : "zro";
    }

    function label(text) {
      const element = document.createElement("div");
      element.className = "turn-label";
      element.textContent = text;
      return element;
    }

    function bubble() {
      const article = document.createElement("article");
      article.className = "turn";
      const inner = document.createElement("div");
      inner.className = "turn-inner";
      const body = document.createElement("div");
      body.className = "prose";
      inner.append(label("zro"), body);
      article.append(inner);
      return { article, body };
    }

    function turnElement(role, content) {
      const article = document.createElement("article");
      article.className = `turn${role === "user" ? " user" : ""}`;
      const inner = document.createElement("div");
      inner.className = "turn-inner";
      const body = document.createElement("div");
      body.className = "prose";
      if (role === "user" || content.startsWith("Error: ")) body.textContent = content;
      else body.innerHTML = render(content);
      inner.append(label(role === "user" ? "You" : "zro"), body);
      article.append(inner);
      return article;
    }

    function turnCount() {
      return turns.querySelectorAll("article").length;
    }

    function nearBottom() {
      return transcript.scrollHeight - transcript.scrollTop - transcript.clientHeight < 120;
    }

    function scrollDown(force = false) {
      if (force || nearBottom()) transcript.scrollTop = transcript.scrollHeight;
    }

    function renderMessages(messages) {
      turns.replaceChildren();
      for (const message of messages) turns.append(turnElement(message.role, message.content));
      $("empty-state").classList.toggle("hidden", messages.length > 0);
      scrollDown(true);
    }

    async function loadSessions() {
      sessions = await api.sessions();
      if (sessionId && !sessions.some((s) => s.id === sessionId)) remember(null);
      renderList();
      renderTitle();
    }

    async function openSession(id) {
      // A reply belongs to the chat it was started in, so it keeps writing there.
      remember(id);
      if (draft?.sessionId === id) {
        turns.replaceChildren();
        for (const message of draft.prior) turns.append(turnElement(message.role, message.content));
        turns.append(draft.reply);
        $("empty-state").classList.add("hidden");
      } else {
        renderMessages(await api.messages(id));
      }
      renderList();
      renderTitle();
      composer.focus();
    }

    async function startEmptySession() {
      const { session_id: id } = await api.newSession();
      remember(id);
      await loadSessions();
      renderMessages([]);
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
      stop.classList.toggle("hidden", !busy);
    }

    function autosize() {
      composer.style.height = "auto";
      composer.style.height = `${Math.min(composer.scrollHeight, 200)}px`;
    }

    async function submit() {
      const text = composer.value.trim();
      if (!text || streaming) return;
      const target = await ensureSession();
      composer.value = "";
      autosize();

      const prior = turnCount() ? await api.messages(target) : [];
      turns.append(turnElement("user", text));
      $("empty-state").classList.add("hidden");

      const reply = bubble();
      reply.body.classList.add("caret");
      reply.body.textContent = "…";
      turns.append(reply.article);
      scrollDown(true);

      streaming = { sessionId: target };
      draft = { sessionId: target, prior, reply: reply.article, text: "" };
      setBusy(true);

      try {
        for await (const event of streamReply({ sessionId: target, message: text, model: modelSelect.value })) {
          if (event.type === "error") {
            draft.text = draft.text ? `${draft.text}\n\nError: ${event.data}` : `Error: ${event.data}`;
            reply.body.classList.remove("caret");
            reply.body.textContent = draft.text;
            break;
          }
          if (event.type !== "delta") continue;
          draft.text += event.data;
          reply.body.innerHTML = render(draft.text);
          scrollDown();
        }
      } catch (error) {
        draft.text = draft.text || `Error: ${error.message}`;
        reply.body.textContent = draft.text;
      } finally {
        reply.body.classList.remove("caret");
        if (draft.text) reply.body.innerHTML = render(draft.text);
        else reply.body.textContent = "Error: the reply was empty.";
        streaming = null;
        draft = null;
        setBusy(false);
        await loadSessions();
      }
    }

    async function cancel() {
      if (!streaming) return;
      await api.cancel(streaming.sessionId).catch(() => {});
    }

    async function loadModels() {
      const current = modelSelect.value;
      try {
        const models = await api.models();
        modelSelect.replaceChildren(new Option("default", ""));
        for (const model of models) modelSelect.append(new Option(model, model));
        if (current) modelSelect.value = current;
      } catch (error) {
        modelSelect.replaceChildren(new Option("default", ""));
        console.warn("model list unavailable", error);
      }
    }

    function wire() {
      void loadModels();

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
        if (id) await openSession(id);
      });

      $("new-chat").addEventListener("click", () => startEmptySession());
      $("open-settings").addEventListener("click", () => {
        location.hash = "#settings";
      });
      send.addEventListener("click", submit);
      stop.addEventListener("click", cancel);
      composer.addEventListener("input", autosize);
      composer.addEventListener("keydown", (event) => {
        if (event.key === "Enter" && !event.shiftKey) {
          event.preventDefault();
          submit();
        }
      });

      const chips = $("empty-chips");
      for (const suggestion of SUGGESTIONS) {
        const chip = document.createElement("button");
        chip.className = "btn btn-ghost btn-xs";
        chip.textContent = suggestion;
        chip.addEventListener("click", () => {
          composer.value = suggestion;
          autosize();
          composer.focus();
        });
        chips.append(chip);
      }
    }

    return {
      root,
      wire,
      async show() {
        await loadSessions();
        if (!sessionId) await ensureSession();
        else await openSession(sessionId);
      },
      async refreshWorkspace() {
        try {
          const config = await api.config();
          $("workspace-name").textContent = config.workspace ? config.workspace.split("/").pop() : "no folder";
          $("workspace-chip").title = config.workspace ?? "No workspace";
        } catch {
          $("workspace-name").textContent = "no folder";
        }
      },
    };
  }

  return { create };
})();
