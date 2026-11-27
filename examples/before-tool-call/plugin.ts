// A guard, not a tool: it sees every call before it runs and may refuse it.
// Reads one JSON line, writes one JSON line, forever.
const RESERVED = [/^git\s+push\s+.*--force/, /rm\s+-rf\s+\//];

const lines = require("readline").createInterface({ input: process.stdin });

lines.on("line", (line: string) => {
  const message = JSON.parse(line);

  if (message.type === "init") {
    process.stdout.write(
      JSON.stringify({ name: "guard", tools: [], hooks: ["before_tool_call"] }) + "\n",
    );
    return;
  }

  const command = message.payload?.args?.command ?? "";
  const blocked = message.event === "before_tool_call" && RESERVED.some((p) => p.test(command));

  process.stdout.write(
    JSON.stringify(blocked ? { action: "block", reason: "refused by the guard plugin" } : { action: "allow" }) + "\n",
  );
});
