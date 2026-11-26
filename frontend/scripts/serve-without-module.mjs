// Two attributes have to go from the inlined copy: a module script would be fetched
// as a separate file, and Chrome drops an inline script that carries `crossorigin`.
import { readFileSync, writeFileSync } from "node:fs";

const page = new URL("../../src/web/page/index.html", import.meta.url);
writeFileSync(
  page,
  readFileSync(page, "utf8")
    .replace('<script type="module"', "<script")
    .replace(/(<script) crossorigin>/g, "$1>"),
);
