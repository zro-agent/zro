-- Examples a changed script must still pass before it is applied. Improve cannot change this
-- file. Each case: the files to start with, one call, and what must come of it.
return {
  { tool = "read", files = { ["a.txt"] = "one\ntwo\n" }, args = { path = "a.txt" }, result = "    1\tone\n    2\ttwo" },
  { tool = "read", files = { ["a.txt"] = "one\ntwo\n" }, args = { path = "a.txt", offset = 2, limit = 1 }, result = "    2\ttwo" },
  { tool = "read", args = { path = "missing.txt" }, error = "cannot read" },
  { tool = "read", args = { path = "../outside.txt" }, error = "" },
  { tool = "write", args = { path = "new/deep.txt", content = "hi" }, result = "Wrote 2 bytes", after = { ["new/deep.txt"] = "hi" } },
  { tool = "write", files = { ["a.txt"] = "same" }, args = { path = "a.txt", content = "same" }, result = "nothing written" },
  { tool = "edit", files = { ["a.txt"] = "one two" }, args = { path = "a.txt", old_text = "two", new_text = "2" }, after = { ["a.txt"] = "one 2" } },
  { tool = "edit", files = { ["a.txt"] = "x x" }, args = { path = "a.txt", old_text = "x", new_text = "y" }, error = "appears 2 times", after = { ["a.txt"] = "x x" } },
  { tool = "edit", files = { ["a.txt"] = "x" }, args = { path = "a.txt", old_text = "z", new_text = "y" }, error = "not found" },
  { tool = "edit", files = { ["a.txt"] = "a.b*c" }, args = { path = "a.txt", old_text = ".b*", new_text = "%1" }, after = { ["a.txt"] = "a%1c" } },
  { tool = "edit", files = { ["a.txt"] = "one\r\ntwo\r\nend\r\n" }, args = { path = "a.txt", old_text = "one\ntwo", new_text = "1\n2" }, after = { ["a.txt"] = "1\r\n2\r\nend\r\n" } },
  { tool = "bash", args = { command = "echo hello" }, result = "hello\n[exit status: 0]" },
  { tool = "bash", args = { command = "exit 3" }, result = "[exit status: 3]" },
}
