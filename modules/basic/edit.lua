-- How many times `part` appears in `text`, and where it first does. Plain text, no patterns.
local function find_all(text, part)
  local count, first, from = 0, nil, 1
  while true do
    local start, stop = text:find(part, from, true)
    if not start then return count, first end
    count, first, from = count + 1, first or start, stop + 1
  end
end

-- `read` shows lines without their endings, so a snippet for a CRLF file arrives with bare LF.
local function crlf(snippet)
  return (snippet:gsub("\r\n", "\n"):gsub("\n", "\r\n"))
end

return {
  name = "edit",
  workspace = true,
  description = "Replace one exact occurrence of old_text with new_text in a workspace file. Fails when old_text is missing or appears more than once, so include enough surrounding text to make it unique.",
  parameters = {
    type = "object",
    properties = {
      path = { type = "string", description = "Path relative to the workspace." },
      old_text = { type = "string", description = "Exact text to replace." },
      new_text = { type = "string", description = "Replacement text." },
    },
    required = { "path", "old_text", "new_text" },
  },
  run = function(args)
    local old, new = args.old_text, args.new_text
    if type(args.path) ~= "string" or type(old) ~= "string" or type(new) ~= "string" or old == "" then
      error("invalid arguments: path, a non-empty old_text and new_text are required", 0)
    end
    if old == new then return "No change: old_text equals new_text." end
    local text = zro.read(args.path)
    if text:find("\r\n", 1, true) and not text:find(old, 1, true) then
      old, new = crlf(old), crlf(new)
    end
    local count, start = find_all(text, old)
    if count == 0 then error("old_text was not found in the file", 0) end
    if count > 1 then
      error(string.format("old_text appears %d times; include more context to make it unique", count), 0)
    end
    zro.write(args.path, text:sub(1, start - 1) .. new .. text:sub(start + #old))
    return "Edited " .. args.path
  end,
}
