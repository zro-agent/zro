// Every server call lives here, so the views only deal with data.
const zroApi = (() => {
  async function request(url, options = {}) {
    const response = await fetch(url, {
      ...options,
      // After the spread: a call's own headers must not drop the JSON content type.
      headers: options.body ? { "content-type": "application/json", ...options.headers } : options.headers,
    });
    if (!response.ok) {
      throw new Error((await response.text()) || `Request failed: ${response.status}`);
    }
    return response.status === 204 ? null : response.json();
  }

  const api = {
    sessions: () => request("/api/sessions"),
    messages: (id) => request(`/api/messages?session_id=${encodeURIComponent(id)}`),
    newSession: () => request("/api/session", { method: "POST", body: "{}" }),
    rename: (id, title) =>
      request(`/api/sessions/${id}`, { method: "PATCH", body: JSON.stringify({ title }) }),
    remove: (id) => request(`/api/sessions/${id}`, { method: "DELETE" }),
    config: () => request("/api/config"),
    saveConfig: (body) => request("/api/config", { method: "POST", body: JSON.stringify(body) }),
    addProvider: (body) => request("/api/providers", { method: "POST", body: JSON.stringify(body) }),
    saveProvider: (id, body) =>
      request(`/api/providers/${encodeURIComponent(id)}`, {
        method: "PUT",
        body: JSON.stringify(body),
      }),
    removeProvider: (id) =>
      request(`/api/providers/${encodeURIComponent(id)}`, { method: "DELETE" }),
    setDefaultProvider: (id) =>
      request(`/api/providers/${encodeURIComponent(id)}/default`, { method: "POST" }),
    models: (providerId) =>
      request(`/api/models?provider_id=${encodeURIComponent(providerId ?? "")}`).then(
        (reply) => reply.models ?? [],
      ),
    mainAgent: () => request("/api/agent"),
    saveMainAgent: (body) => request("/api/agent", { method: "PUT", body: JSON.stringify(body) }),
    browse: (path) => request(`/api/workspace?path=${encodeURIComponent(path || "")}`),
    tools: () => request("/api/tools"),
    extensions: () => request("/api/extensions"),
    reloadExtensions: () => request("/api/extensions", { method: "POST" }),
    cancel: (id) =>
      request(`/api/chat/cancel?session_id=${encodeURIComponent(id)}`, { method: "POST" }),
  };

  // Streamed turn: yields {type: "session"|"delta"|"error"} and resolves on "done".
  // AbortController allows the stop button or navigation to cancel the fetch.
  async function* streamReply({ sessionId, message, model, providerId, signal }) {
    const query = new URLSearchParams({ message });
    if (sessionId) query.set("session_id", sessionId);
    if (model) query.set("model", model);
    if (providerId) query.set("provider_id", providerId);

    const controller = new AbortController();
    const abortSignal = signal ?? controller.signal;
    // Safety net: abort after 5 minutes even if server keep-alive fails.
    const safetyTimeout = setTimeout(() => controller.abort(), 5 * 60 * 1000);
    if (signal) {
      signal.addEventListener("abort", () => controller.abort(), { once: true });
    }

    try {
      const response = await fetch(`/api/chat/stream?${query}`, { signal: abortSignal });
      if (!response.ok) throw new Error((await response.text()) || "The reply could not start.");

      const reader = response.body.getReader();
      const decoder = new TextDecoder();
      let buffer = "";
      for (;;) {
        const { value, done } = await reader.read();
        if (done) {
          buffer += decoder.decode();
        } else {
          buffer += decoder.decode(value, { stream: true });
        }
        buffer = buffer.replace(/\r\n/g, "\n");
        // Events are separated by a blank line; data lines hold the payload.
        let split;
        while ((split = buffer.indexOf("\n\n")) !== -1) {
          const raw = buffer.slice(0, split);
          buffer = buffer.slice(split + 2);
          const event = { type: "delta", data: "" };
          let hasData = false;
          for (const line of raw.split("\n")) {
            if (line.startsWith("event:")) event.type = line.slice(6).trim();
            else if (line.startsWith("data:")) {
              const payload = line.slice(5).replace(/^ /, "");
              event.data = hasData ? `${event.data}\n${payload}` : payload;
              hasData = true;
            }
          }
          if (event.type === "done") return;
          yield event;
        }
        if (done) break;
      }
      // Stream ended — flush any trailing event without a final blank line.
      buffer = buffer.trim();
      if (buffer) {
        const event = { type: "delta", data: "" };
        let hasData = false;
        for (const line of buffer.split("\n")) {
          if (line.startsWith("event:")) event.type = line.slice(6).trim();
          else if (line.startsWith("data:")) {
            const payload = line.slice(5).replace(/^ /, "");
            event.data = hasData ? `${event.data}\n${payload}` : payload;
            hasData = true;
          }
        }
        if (event.type !== "done") yield event;
      }
    } finally {
      clearTimeout(safetyTimeout);
    }
  }

  return { api, streamReply };
})();
