-- Skills module: written how-tos the agent loads when a task calls for one.
-- A skill is a folder holding SKILL.md in ~/.zroagent/skills/ or {workspace}/.zro/skills/.
-- Each turn the model is told the names; it reads one with use_skill, and the person
-- runs one by starting a message with /name. Skills are read afresh every time.
return {
  name = "skills",
  timeout = 300,
  hooks = { "before_turn", "commands" },
  tools = {
    zro.include("skill.lua"),
  },
}