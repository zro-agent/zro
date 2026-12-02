-- The name stays `bash` on every OS, so hooks and tool lists work everywhere.
local description
if zro.windows then
  description = "Run a PowerShell command in the workspace (this machine is Windows, so write PowerShell, not bash) and return its output and exit status. Use it to list files, search, build or run tests. Output is truncated to the last 2000 lines."
else
  description = "Run a bash command in the workspace and return its output and exit status. Use it to list files, search with rg, build or run tests. Output is truncated to the last 2000 lines."
end

return {
  name = "bash",
  workspace = true,
  description = description,
  parameters = {
    type = "object",
    properties = {
      command = { type = "string", description = "The command to run." },
      description = { type = "string", description = "What the command does, in five words." },
      timeout_ms = { type = "integer", description = "Timeout in milliseconds; defaults to 120000, at most 300000." },
    },
    required = { "command" },
  },
  run = function(args)
    if type(args.command) ~= "string" then error("invalid arguments: command is required", 0) end
    local ran = zro.exec(args.command, args.timeout_ms and math.floor(args.timeout_ms))
    local text = ran.stdout
    if ran.stderr ~= "" then
      if text ~= "" and text:sub(-1) ~= "\n" then text = text .. "\n" end
      text = text .. ran.stderr
    end
    if text:match("^%s*$") then text = "(no output)" end
    return string.format("%s\n[exit status: %d]", zro.cap_tail(text), ran.status)
  end,
}
