local DEFAULT_LINES = 2000

return {
  name = "read",
  workspace = true,
  description = "Read a text file from the workspace. Returns numbered lines, at most 2000 by default; use offset (1-based line) and limit for large files.",
  parameters = {
    type = "object",
    properties = {
      path = { type = "string", description = "Path relative to the workspace." },
      offset = { type = "integer", description = "First line to return, 1-based." },
      limit = { type = "integer", description = "Number of lines to return." },
    },
    required = { "path" },
  },
  run = function(args)
    if type(args.path) ~= "string" then error("invalid arguments: path is required", 0) end
    local first = math.max(math.floor(args.offset or 1), 1)
    local lines = zro.read_lines(args.path, first, math.max(math.floor(args.limit or DEFAULT_LINES), 0))
    if #lines == 0 then
      return string.format("%s has no lines at or after %d", args.path, first)
    end
    local out = {}
    for index, line in ipairs(lines) do
      out[index] = string.format("%5d\t%s\n", first + index - 1, line)
    end
    return zro.cap_head(table.concat(out))
  end,
}
