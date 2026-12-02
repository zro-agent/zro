return {
  name = "write",
  workspace = true,
  description = "Create or overwrite a file in the workspace. Parent directories are created. Overwrites the whole file, so prefer edit for small changes.",
  parameters = {
    type = "object",
    properties = {
      path = { type = "string", description = "Path relative to the workspace." },
      content = { type = "string", description = "Full file content." },
    },
    required = { "path", "content" },
  },
  run = function(args)
    if type(args.path) ~= "string" or type(args.content) ~= "string" then
      error("invalid arguments: path and content are required", 0)
    end
    local ok, current = pcall(zro.read, args.path)
    if ok and current == args.content then
      return args.path .. " already has that content; nothing written"
    end
    zro.write(args.path, args.content)
    return string.format("Wrote %d bytes to %s", #args.content, args.path)
  end,
}
