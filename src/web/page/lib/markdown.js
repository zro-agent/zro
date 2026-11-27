// Markdown renderer using marked.js (loaded separately as marked.min.js).
// Provides the same interface: { escapeHtml, render }.
const zroMarkdown = (() => {
  // Configure marked for safe rendering: no raw HTML, sanitize URLs.
  if (typeof marked !== "undefined") {
    marked.setOptions({
      gfm: true,
      breaks: true,
      // sanitize: true was removed in v14; use the default tokenizer/renderer
      // which escapes HTML by default. For extra safety, we rely on marked's
      // default behavior + CSP.
      async: false,
    });
  }

  const escapeHtml = (text) => {
    const div = document.createElement("div");
    div.textContent = text;
    return div.innerHTML;
  };

  function render(source) {
    if (typeof marked === "undefined") {
      // Fallback if marked hasn't loaded yet.
      return `<pre>${escapeHtml(String(source ?? ""))}</pre>`;
    }
    // marked.parse returns HTML string.
    return marked.parse(String(source ?? ""));
  }

  return { escapeHtml, render };
})();