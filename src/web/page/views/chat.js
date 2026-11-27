// Chat view: a rail of saved chats beside one transcript.
const zroChat = (() => {
  const STORAGE_KEY = "zro.session";
  const SUGGESTIONS = [
    "What is in this folder?",
    "Run the tests",
    "Summarise the README",
    "Create notes.md with a short plan",
  ];

  async function create() {
    const { api, streamReply } = zroApi;
    const { render } = zroMarkdown;
    const root = await zroFragments.load("chat");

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

    function renderTitle() {
      const current = sessions.find((s) => s.id === sessionId);
      document.title = current ? `${current.title} · zro` : "zro";
    }

    function label(text) {
      const element = document.createElement("strong");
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
      return { article, inner, body };
    }

    // A tool call is a footnote, not an answer: one dim line above the bubble.
    function toolNote(content) {
      const [name, ...rest] = content.split(" ");
      const note = document.createElement("div");
      note.className = "turn-note";
      const tool = document.createElement("code");
      tool.textContent = name;
      const args = document.createElement("span");
      args.textContent = rest.join(" ");
      note.append(tool, args);
      return note;
    }

    // The call sits at the top of the bubble it produced, like a header line.
    function turnElement(role, content, notes = []) {
      const article = document.createElement("article");
      article.className = role === "user" ? "turn user" : "turn";
      const inner = document.createElement("div");
      inner.className = "turn-inner";
      inner.append(...notes.map(toolNote), label(role === "user" ? "You" : "zro"));
      const body = document.createElement("div");
      body.className = "prose";
      if (role === "user" || content.startsWith("Error: ")) body.textContent = content;
      else body.innerHTML = render(content);
      inner.append(body);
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

    // Tool rows belong to the answer that follows them, so they travel with it.
    function renderThread(messages) {
      const parts = [];
      let notes = [];
      for (const message of messages) {
        if (message.role === "tool") {
          notes.push(message.content);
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
    }

    async function openSession(id) {
      // A reply belongs to the chat it was started in, so it keeps writing there.
      remember(id);
      if (draft?.sessionId === id) {
        turns.replaceChildren();
        turns.append(...renderThread(draft.prior));
        turns.append(draft.reply);
        $("empty-state").hidden = true;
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
      stop.hidden = !busy;
    }

    // Shrink to nothing, measure the wrapped text, then cap it so the transcript keeps its room.
    function autosize() {
      composer.style.height = "0";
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
      $("empty-state").hidden = true;

      const reply = bubble();
      reply.body.classList.add("caret");
      reply.body.textContent = "…";
      turns.append(reply.article);
      scrollDown(true);

      streaming = { sessionId: target };
      draft = { sessionId: target, prior, reply: reply.article, inner: reply.inner, body: reply.body, text: "" };
      setBusy(true);

      try {
        for await (const event of streamReply({ sessionId: target, message: text, model: modelSelect.value })) {
          if (event.type === "error") {
            draft.text = draft.text ? `${draft.text}\n\nError: ${event.data}` : `Error: ${event.data}`;
            reply.body.classList.remove("caret");
            reply.body.textContent = draft.text;
            break;
          }
          if (event.type === "tool") {
            // The call lands at the top of the bubble that is being written.
            const call = JSON.parse(event.data);
            reply.inner.insertBefore(toolNote(`${call.name} ${call.args}`), reply.body);
            scrollDown();
            continue;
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
        if (draft.text) {
          reply.body.innerHTML = render(draft.text);
          if (draft.text.startsWith("Error: ")) reply.body.classList.add("error");
        } else {
          reply.body.textContent = "Error: the reply was empty.";
          reply.body.classList.add("error");
        }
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
        chip.className = "chip";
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
          const folder = config.workspace ?? "No workspace";
          modelSelect.title = `Workspace: ${folder}`;
        } catch {
          modelSelect.title = "Workspace: no folder";
        }
      },
    };
  }

  return { create };
})();
