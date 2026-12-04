-- use_skill: load a skill's instructions by name.
-- Skills are folders under ~/.zroagent/skills/ and {workspace}/.zro/skills/
-- containing a SKILL.md file with frontmatter: name, description, and body.

local M = {}
local RESERVED = "compact"
local MAX_SKILL_BYTES = 50 * 1024
local MAX_DESCRIPTION_CHARS = 200

--- Parse SKILL.md frontmatter and body
-- @param text string
-- @return name string|nil, description string|nil, body string
local function parse(text)
  local front, body = text:match("^%s*%-%-%-\n(.-)\n%-%-%-")
  if not front or not body then
    return nil, nil, text
  end
  local function field(key)
    local line = front:match(key .. ":%s*([^\n]+)")
    if line then
      line = line:match("^%s*(.-)%s*$")
      line = line:gsub('^["\']', ''):gsub('["\']$', '')
      if line ~= "" then return line end
    end
    return nil
  end
  body = body:gsub("^[%-\r\n]+", "")
  return field("name"), field("description"), body
end

--- Get skill roots from context
-- @param context table
-- @return table of paths
local function roots(context)
  local home = os.getenv("HOME") or "."
  local roots = { home .. "/.zroagent/skills" }
  local workspace = context and context.workspace
  if workspace and workspace ~= "" then
    table.insert(roots, workspace .. "/.zro/skills")
  end
  return roots
end

--- Find all skills under the given roots
-- @param roots table of paths
-- @return table of skills keyed by name
local function find_skills(roots)
  local skills = {}
  for _, root in ipairs(roots) do
    -- List directory entries using ls
    local ok, result = pcall(function()
      return zro.exec("ls", "-1", root)
    end)
    if ok and result.code == 0 then
      for folder in result.stdout:gmatch("[^\n]+") do
        local skill_path = root .. "/" .. folder .. "/SKILL.md"
        local text = zro.read(skill_path)
        if text and text ~= "" then
          local name, description, body = parse(text)
          name = name or folder
          if name == RESERVED or not name:match("^[%w%-_]+$") then
            goto continue
          end
          -- description: first line of body if not in frontmatter
          if not description then
            local first = body:match("([^\n]+)")
            if first then
              description = first:gsub("^#+%s*", ""):gsub("^%s*(.-)%s*$", "%1")
            end
          end
          description = (description or ""):sub(1, MAX_DESCRIPTION_CHARS)
          -- truncate body to MAX_SKILL_BYTES at char boundary
          local body_bytes = #body
          if body_bytes > MAX_SKILL_BYTES then
            body = body:sub(1, MAX_SKILL_BYTES)
            -- Ensure valid UTF-8 (truncate at last valid byte)
            while #body > 0 and body:byte(-1) >= 0x80 do
              body = body:sub(1, -2)
            end
          end
          skills[name] = {
            description = description,
            body = body,
            folder = root .. "/" .. folder,
          }
        end
        ::continue::
      end
    end
  end
  return skills
end

--- Format loaded skill text
local function loaded(name, skill)
  return string.format("The skill `%s` (its files are in %s):\n\n%s", name, skill.folder, skill.body)
end

--- Module init: declare tools and hooks
function M.init()
  return {
    name = "skills",
    hooks = { "before_turn", "commands" },
    tools = {
      {
        name = "use_skill",
        description = "Load a skill's instructions by name. Do this before a task one of the listed skills covers.",
        parameters = {
          type = "object",
          properties = { name = { type = "string" } },
          required = { "name" },
        },
      },
    },
  }
end

--- Handle tool calls
function M.tool(message, context)
  if message.name == "use_skill" then
    local name = message.args.name
    local skills = find_skills(roots(context))
    local skill = skills[name]
    if skill then
      return { result = loaded(name, skill) }
    else
      return { error = "no skill named " .. name }
    end
  end
  return { action = "allow" }
end

--- Handle events: commands (list skills for slash commands) and before_turn
function M.event(message, context)
  if message.event == "commands" then
    local skills = find_skills(roots(context))
    local commands = {}
    for name, skill in pairs(skills) do
      table.insert(commands, { name = name, description = skill.description })
    end
    return { action = "modify", payload = { commands = commands } }
  end

  if message.event == "before_turn" then
    -- Skip if this is a child chat (has parent)
    if context.parent and context.parent ~= "" then
      return { action = "allow" }
    end

    local typed = message.payload and message.payload.message or ""
    local invoked = typed:match("^/(%S+)")
    if invoked then
      local rest = typed:sub(#invoked + 2)
      local skills = find_skills(roots(context))
      local skill = skills[invoked]
      if skill then
        local text = string.format("Follow this skill. %s\n\nMy request: %s", loaded(invoked, skill), rest)
        return { action = "modify", payload = { message = text } }
      end
    end

    local skills = find_skills(roots(context))
    if next(skills) == nil then
      return { action = "allow" }
    end

    local listed = {}
    for name, skill in pairs(skills) do
      table.insert(listed, string.format("- %s: %s", name, skill.description))
    end
    local text = "Skills you can load with use_skill:\n" .. table.concat(listed, "\n")
    return { action = "modify", payload = { context = text } }
  end

  return { action = "allow" }
end

return M