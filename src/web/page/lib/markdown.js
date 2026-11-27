// A small markdown reader: enough for model replies, no dependencies.
// Raw HTML in model output is escaped, never rendered.
const zroMarkdown = (() => {
  const escapeHtml = (text) =>
    String(text).replace(/[&<>"']/g, (char) => ({
      "&": "&amp;",
      "<": "&lt;",
      ">": "&gt;",
      '"': "&quot;",
      "'": "&#39;",
    })[char]);

  // Inline spans. Code first so its content is never styled further.
  function inline(text) {
    const codes = [];
    let out = text.replace(/`([^`]+)`/g, (_, code) => {
      codes.push(code);
      return `\u0000${codes.length - 1}\u0000`;
    });
    out = escapeHtml(out);
    out = out.replace(/!\[([^\]]*)\]\(([^)\s]+)\)/g, (_, alt, src) => `<img alt="${alt}" src="${src}">`);
    out = out.replace(/\[([^\]]+)\]\(([^)\s]+)\)/g, (_, label, href) => `<a href="${href}" rel="noreferrer">${label}</a>`);
    out = out.replace(/~~([^~]+)~~/g, "<del>$1</del>");
    out = out.replace(/\*\*([^*]+)\*\*/g, "<strong>$1</strong>");
    out = out.replace(/(^|[^*])\*([^*]+)\*/g, "$1<em>$2</em>");
    out = out.replace(/(^|[^_])_([^_]+)_/g, "$1<em>$2</em>");
    return out.replace(/\u0000(\d+)\u0000/g, (_, index) => `<code>${escapeHtml(codes[Number(index)])}</code>`);
  }

  function tableRow(line) {
    return line.trim().replace(/^\||\|$/g, "").split("|").map((cell) => cell.trim());
  }

  function render(source) {
    const lines = String(source ?? "").replace(/\r\n/g, "\n").split("\n");
    const html = [];
    let index = 0;

    while (index < lines.length) {
      const line = lines[index];

      const fence = line.match(/^\s*(```|~~~)\s*(\S*)/);
      if (fence) {
        const body = [];
        index += 1;
        while (index < lines.length && !lines[index].trimStart().startsWith(fence[1])) {
          body.push(lines[index]);
          index += 1;
        }
        index += 1; // closing fence, or end of text
        const language = fence[2] ? ` class="language-${escapeHtml(fence[2])}"` : "";
        html.push(`<pre><code${language}>${escapeHtml(body.join("\n"))}</code></pre>`);
        continue;
      }

      if (!line.trim()) {
        index += 1;
        continue;
      }

      const heading = line.match(/^(#{1,6})\s+(.*)$/);
      if (heading) {
        const level = heading[1].length;
        html.push(`<h${level}>${inline(heading[2])}</h${level}>`);
        index += 1;
        continue;
      }

      if (/^\s*([-*_])\s*\1\s*\1[\s\-*_]*$/.test(line)) {
        html.push("<hr>");
        index += 1;
        continue;
      }

      if (line.includes("|") && index + 1 < lines.length && /^\s*\|?[\s:-]+\|[\s:|-]*$/.test(lines[index + 1])) {
        const head = tableRow(line);
        index += 2;
        const rows = [];
        while (index < lines.length && lines[index].includes("|") && lines[index].trim()) {
          rows.push(tableRow(lines[index]));
          index += 1;
        }
        const cell = (tag, text) => `<${tag}>${inline(text)}</${tag}>`;
        html.push(
          `<table><thead><tr>${head.map((c) => cell("th", c)).join("")}</tr></thead>` +
            `<tbody>${rows.map((row) => `<tr>${row.map((c) => cell("td", c)).join("")}</tr>`).join("")}</tbody></table>`,
        );
        continue;
      }

      if (/^\s*>/.test(line)) {
        const body = [];
        while (index < lines.length && /^\s*>/.test(lines[index])) {
          body.push(lines[index].replace(/^\s*>\s?/, ""));
          index += 1;
        }
        html.push(`<blockquote>${render(body.join("\n"))}</blockquote>`);
        continue;
      }

      const bullet = /^\s*[-*+]\s+/;
      const ordered = /^\s*\d+[.)]\s+/;
      if (bullet.test(line) || ordered.test(line)) {
        const pattern = bullet.test(line) ? bullet : ordered;
        const tag = bullet.test(line) ? "ul" : "ol";
        const items = [];
        while (index < lines.length && pattern.test(lines[index])) {
          items.push(`<li>${inline(lines[index].replace(pattern, ""))}</li>`);
          index += 1;
        }
        html.push(`<${tag}>${items.join("")}</${tag}>`);
        continue;
      }

      const body = [];
      while (index < lines.length && lines[index].trim() && !/^\s*(```|~~~|>|#{1,6}\s)/.test(lines[index])) {
        body.push(lines[index]);
        index += 1;
      }
      html.push(`<p>${inline(body.join("\n")).replace(/\n/g, "<br>")}</p>`);
    }
    return html.join("");
  }

  return { escapeHtml, render };
})();
