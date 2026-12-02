-- The agent's file and shell tools. zro ships no tools of its own: these are ordinary Lua,
-- one file each, and an edit applies to the next call. A script that will not load is
-- replaced by its copy in .pristine/.
return {
  name = "basic",
  -- Seconds a call may take; a command's own timeout is usually shorter.
  timeout = 300,
  tools = {
    zro.include("read.lua"),
    zro.include("bash.lua"),
    zro.include("edit.lua"),
    zro.include("write.lua"),
  },
}
