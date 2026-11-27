// A guard, not a tool: it sees every tool call before it runs and may refuse it.
// One JSON line in, one JSON line out, forever. Runs on bun, or node as a fallback.
const RESERVED = [/^git\s+push\s+.*--force/, /rm\s+-rf\s+\//];
const readline = require("readline").createInterface({ input: process.stdin });

readline.on("line", (line) => {
  const message = JSON.parse(line);
  if (message.type === "init") {
    return say({ name: "guard", tools: [], hooks: ["before_tool_call"] });
  }
  const args = (message.payload && message.payload.args) || {};
  // `args` arrives as the raw JSON string the model produced.
  const parsed = typeof args === "string" ? JSON.parse(args || "{}") : args;
  const command = (parsed && parsed.command) || "";
  const blocked = message.event === "before_tool_call" && RESERVED.some((re) => re.test(command));
  say(blocked ? { action: "block", reason: "refused by the guard plugin" } : { action: "allow" });
});

function say(reply) {
  process.stdout.write(JSON.stringify(reply) + "\n");
}
