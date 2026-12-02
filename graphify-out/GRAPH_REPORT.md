# Graph Report - zro  (2026-12-02)

## Corpus Check
- 65 files · ~73,106 words
- Verdict: corpus is large enough that graph structure adds value.
- Unclassified: 8 file(s) not represented in the graph (top: .woff2 3, (none) 2, .ico 2)

## Summary
- 1174 nodes · 2764 edges · 68 communities (40 shown, 28 thin omitted)
- Extraction: 98% EXTRACTED · 2% INFERRED · 0% AMBIGUOUS · INFERRED: 62 edges (avg confidence: 0.8)
- Token cost: 0 input · 0 output

## Graph Freshness
- Built from commit: `55fbf510`
- Run `git rev-parse HEAD` and compare to check if the graph is stale.
- Run `graphify update .` after code changes (no API cost).

## Community Hubs (Navigation)
- modules.rs
- chat.rs
- web/api.rs
- state.rs
- hub.rs
- provider.rs
- src/main.rs
- lua.rs
- .send
- Store
- guard.rs
- web/mod.rs
- tools.rs
- Turn
- agent/mod.rs
- memory/src/store.rs
- workspace.rs
- folder
- oauth.rs
- subagent/src/store.rs
- zro-memory
- Architecture — how zrocore fits together
- auth.rs
- Core Requirements — the harness
- Module
- LoginStatus
- src/config.rs
- Auth
- ModuleHook
- Module
- ask
- zro
- zro icon
- app.js
- api.js
- dropdown.js
- fragments.js
- markdown.js
- chat.js
- settings.js
- tailscale.sh
- zro-mcp
- zro-subagent
- zrocore
- .new
- .on_dispatch
- Hub
- .respond_stream
- ToolFilter
- Module Requirements — the modules
- 5. Recipes
- 2. Protocol — JSONL over stdin/stdout
- Building a module
- 4. Messages
- zro-improve
- MainAgent
- Server
- LoginState
- Backend

## God Nodes (most connected - your core abstractions)
1. `AppState` - 51 edges
2. `Modules` - 39 edges
3. `ChatManager` - 38 edges
4. `ChatSession` - 30 edges
5. `Store` - 28 edges
6. `AppConfig` - 26 edges
7. `Workspace` - 25 edges
8. `ProviderConfig` - 25 edges
9. `AgentSettings` - 21 edges
10. `Module` - 21 edges

## Surprising Connections (you probably didn't know these)
- `get_scripts()` --references--> `Script`  [INFERRED]
  src/web/api.rs → src/backend/lua.rs
- `chats_keep_their_own_folder()` --calls--> `folder()`  [INFERRED]
  src/backend/chat.rs → src/backend/modules.rs
- `workspaces_are_listed_defaulted_removed_and_picked_per_chat()` --calls--> `folder()`  [INFERRED]
  src/web/mod.rs → src/backend/modules.rs
- `get_provider_kinds()` --references--> `KindView`  [INFERRED]
  src/web/api.rs → src/backend/provider.rs
- `oauth_provider()` --references--> `Kind`  [INFERRED]
  src/web/api.rs → src/backend/provider.rs

## Import Cycles
- 1-file cycle: `src/backend/agent/mod.rs -> src/backend/agent/mod.rs`
- 1-file cycle: `src/backend/workspace.rs -> src/backend/workspace.rs`
- 1-file cycle: `src/backend/chat.rs -> src/backend/chat.rs`
- 1-file cycle: `src/backend/config.rs -> src/backend/config.rs`
- 1-file cycle: `src/backend/bundled.rs -> src/backend/bundled.rs`
- 1-file cycle: `src/backend/provider.rs -> src/backend/provider.rs`
- 1-file cycle: `src/backend/store.rs -> src/backend/store.rs`
- 1-file cycle: `src/backend/turn.rs -> src/backend/turn.rs`
- 1-file cycle: `src/web/guard.rs -> src/web/guard.rs`
- 2-file cycle: `src/backend/agent/mod.rs -> src/backend/modules.rs -> src/backend/agent/mod.rs`

## Communities (68 total, 28 thin omitted)

### Community 0 - "modules.rs"
Cohesion: 0.10
Nodes (18): a_python_folder_starts_python3_on_its_own_file(), an_empty_folder_explains_what_is_missing(), BASIC, CALL_TIMEOUT, INIT_TIMEOUT, launcher(), load_all(), MAX_TOOL_SECONDS (+10 more)

### Community 1 - "chat.rs"
Cohesion: 0.06
Nodes (41): AgentSettings, run_tool(), ToolCallRecord, a_chat_remembers_its_provider_and_model(), a_chat_reports_its_context_and_compacts_to_a_summary(), a_chats_own_instructions_and_tools_survive_turns_and_restarts(), a_nearly_full_chat_is_compacted_before_its_next_turn(), a_new_chat_uses_the_shared_folder() (+33 more)

### Community 2 - "web/api.rs"
Cohesion: 0.08
Nodes (79): validate_agent_settings(), ModuleList, add_provider(), add_workspace(), bad_request(), change_script(), chat_cancel_handler(), chat_handler() (+71 more)

### Community 3 - "state.rs"
Cohesion: 0.06
Nodes (41): Api, FIX_INSTRUCTIONS, INSTRUCTIONS, MAX_PROPOSALS, parse(), POLLS, prompt(), Proposal (+33 more)

### Community 4 - "hub.rs"
Cohesion: 0.11
Nodes (8): CALL_DEADLINE, content_text(), joins_text_and_marks_other_parts(), MAX_PENDING, Pending, START_DEADLINE, Tool, tools_of()

### Community 5 - "provider.rs"
Cohesion: 0.06
Nodes (24): a_kind_that_needs_a_base_url_refuses_to_build_without_one(), an_unusable_provider_fails_the_turn_with_the_reason(), api(), Auth, ApiKey, None, OAuth, BaseUrl (+16 more)

### Community 6 - "src/main.rs"
Cohesion: 0.06
Nodes (20): port(), build_app(), daemon_pid_path(), DaemonPidFile, detach_server(), existing_daemon_pid(), init_tracing(), main() (+12 more)

### Community 7 - "lua.rs"
Cohesion: 0.06
Nodes (39): a_runaway_script_or_command_is_stopped_and_others_run_beside_it(), a_script_change_is_checked_swapped_and_restorable(), a_script_reaches_files_only_inside_the_chats_folder(), answer(), call(), cap_head(), cap_tail(), check() (+31 more)

### Community 9 - "Store"
Cohesion: 0.06
Nodes (21): a_provider_is_checked_against_its_kind(), AppConfig, .STORE_KEY, clean_endpoint(), clean_name(), clean_url(), DEFAULT_HOST, DEFAULT_PORT (+13 more)

### Community 10 - "guard.rs"
Cohesion: 0.08
Nodes (20): a_bundled_module_is_installed_refreshed_and_never_overwrites_someone_elses(), a_module_without_a_page_is_still_refreshed(), Bundled, install(), install_one(), install_scripts(), is_ours(), MARKER (+12 more)

### Community 11 - "web/mod.rs"
Cohesion: 0.13
Nodes (16): a_chat_can_be_made_hidden_with_its_own_instructions_under_a_parent(), a_module_page_can_call_its_module(), a_tool_can_be_run_in_a_chat_from_outside_a_turn(), assets_and_page_are_never_cached_stale(), call(), create_router(), models_can_be_probed_by_kind_before_a_provider_is_saved(), module_pages_are_served_from_web_and_nothing_else() (+8 more)

### Community 12 - "tools.rs"
Cohesion: 0.06
Nodes (34): Api, enc(), TIMEOUT, handle(), main(), reply(), error_text(), error_text_reads_the_common_shapes() (+26 more)

### Community 14 - "agent/mod.rs"
Cohesion: 0.10
Nodes (4): DEFAULT_MAIN_PREAMBLE, RESULT_LIMIT, result_text(), USE_TOOL

### Community 15 - "memory/src/store.rs"
Cohesion: 0.09
Nodes (35): Api, capture(), head(), INSTRUCTIONS, Learned, MAX_FACTS, MAX_INPUT_CHARS, parse() (+27 more)

### Community 16 - "workspace.rs"
Cohesion: 0.14
Nodes (4): MODULES, expand_home(), MAX_LISTED_FILES, SKIPPED_DIRS

### Community 17 - "folder"
Cohesion: 0.20
Nodes (10): a_model_turn_uses_a_module_tool_and_the_hook_blocks_a_builtin(), a_tool_list_can_hide_the_search_tools_and_deferred_tools(), before_turn_context_rides_beside_the_message(), cancel_interrupts_a_slow_tool(), folder(), modules_append_to_or_replace_the_default_instructions(), modules_are_told_which_chat_calls_them_and_where_the_api_is(), no_deferred_tools_means_no_search_tools() (+2 more)

### Community 18 - "oauth.rs"
Cohesion: 0.25
Nodes (3): failed(), FileStore, write_private()

### Community 19 - "subagent/src/store.rs"
Cohesion: 0.23
Nodes (16): accepts_good_personas(), Config, CONFIG, default_personas(), ensure_personas(), load_config(), load_personas(), Persona (+8 more)

### Community 21 - "Architecture — how zrocore fits together"
Cohesion: 0.20
Nodes (10): 1. The whole picture, 2. Startup, 3. A turn, end to end, 4. History and the tool records, 5. Tools and the workspace, 6. What the browser talks to, 7. Where state lives, 8. Failure behaviour (+2 more)

### Community 22 - "auth.rs"
Cohesion: 0.15
Nodes (8): is_signed_in(), LOGINS, prompt(), PROMPT_WAIT, ShowCode, sign_out(), starting_again_cancels_the_sign_in_that_was_running(), store()

### Community 23 - "Core Requirements — the harness"
Cohesion: 0.22
Nodes (9): 1. Shape, 2. LLM loop, 3. Tools, 4. The module seam (host side only), 5. Robustness at the seam, 6. Interfaces the host must expose, 7. Out of scope, Core Requirements — the harness (+1 more)

### Community 24 - "Module"
Cohesion: 0.20
Nodes (9): a_silent_module_times_out(), deferred_tools_are_found_with_tool_search_and_run_with_use_tool(), EventReply, folder_name(), module_calls_queue_and_stay_in_step_after_one_is_abandoned(), RpcReply, the_tool_timeout_comes_from_init_and_is_clamped(), truncate() (+1 more)

### Community 25 - "LoginStatus"
Cohesion: 0.25
Nodes (5): a_failed_flow_reports_why(), a_sign_in_is_pending_with_its_code_then_signed_in(), Login, Logins, LoginStatus

### Community 26 - "src/config.rs"
Cohesion: 0.29
Nodes (12): a_server_is_local_or_remote_not_both(), accepts_good_names(), File, FILE, load(), rejects_bad_names_duplicates_and_empty_commands(), save(), server() (+4 more)

### Community 27 - "Auth"
Cohesion: 0.19
Nodes (10): Auth, Needed, None, SignedIn, connect(), connect_local(), connect_remote(), Live (+2 more)

### Community 28 - "ModuleHook"
Cohesion: 0.23
Nodes (8): a_tool_filter_allows_only_the_listed_or_denies_only_the_listed(), HookDecision, Allow, Block, Modify, HookEvent, ModuleHook, Deny

### Community 29 - "Module"
Cohesion: 0.18
Nodes (10): a_module_answers_init_tool_and_event(), InitReply, InstructionsMode, Append, Replace, Module, module_tool(), ModuleInstructions (+2 more)

### Community 30 - "ask"
Cohesion: 0.22
Nodes (7): ask(), decide(), Modules, Verdict, Allow, Block, Modify

### Community 31 - "zro"
Cohesion: 0.29
Nodes (7): Bundled, Docs, Extend it in twenty lines, Safe to leave running, Try it, What you get, zro

### Community 47 - ".new"
Cohesion: 0.25
Nodes (5): account_models(), Authenticator, ChatGpt, Copilot, signed_in()

### Community 48 - ".on_dispatch"
Cohesion: 0.18
Nodes (3): record(), tool_call(), unwrap_use_tool()

### Community 49 - "Hub"
Cohesion: 0.40
Nodes (6): Hub, handle(), init_reply(), main(), rpc(), status()

### Community 51 - "ToolFilter"
Cohesion: 0.20
Nodes (6): a_chats_tool_list_limits_what_the_model_is_offered(), ToolFilter, Allow, tools(), basic(), module_tools_stand_alone_and_replace_built_ins_of_the_same_name()

### Community 52 - "Module Requirements — the modules"
Cohesion: 0.15
Nodes (13): 10. Bundled module: Improve, 11. Improve and Lua tools, 12. Lua modules, 13. Out of scope, 1. Files and placement, 3. Process management, 4. Rig integration (the only two touch points), 5. Errors and logging (+5 more)

### Community 53 - "5. Recipes"
Cohesion: 0.20
Nodes (10): 5.1 A tool (Python), 5.2 A guard (Node), 5.3 Rewrite or refuse the user's message (Python), 5.4 Replace a `basic` tool, 5.5 Do something after every reply (Python), 5.6 Defer a large tool set (Python), 5.7 Add a page (any language), 5.8 Let a page save a setting (`rpc`) (+2 more)

### Community 54 - "2. Protocol — JSONL over stdin/stdout"
Cohesion: 0.22
Nodes (9): 2.1 `init`, 2.2 `event`, 2.3 `tool`, 2.4 Deferred tools, 2.5 Pages, 2.6 `rpc`, 2.7 Session context and the app's API, 2.8 Per-chat overrides (`POST /api/session`) (+1 more)

### Community 55 - "Building a module"
Cohesion: 0.29
Nodes (7): 1. What a module is, 2. Where to put it, 3. The loop every module has, 6. Test it before installing, 7. Checklist before you say it works, 8. Limits to respect, Building a module

### Community 56 - "4. Messages"
Cohesion: 0.33
Nodes (6): 4.1 `init`: once, at startup, 4.2 `tool`: when the model calls one of your tools, 4.3 `rpc`: when your own page calls you, 4.4 `event`: for each hook you subscribed to, 4.5 `context`: which chat is calling, 4. Messages

### Community 60 - "LoginState"
Cohesion: 0.40
Nodes (5): LoginState, Failed, Pending, SignedIn, SignedOut

### Community 61 - "Backend"
Cohesion: 0.50
Nodes (3): Backend, Lua, Process

## Knowledge Gaps
- **37 isolated node(s):** `zrocore`, `Proposed`, `Approved`, `Rejected`, `Allow` (+32 more)
  These have ≤1 connection - possible missing edges or undocumented components. (Counts symbols only; 327 node(s) total have ≤1 connection when file, concept and rationale nodes are included.)
- **28 thin communities (<3 nodes) omitted from report** — run `graphify query` to explore isolated nodes.

## Suggested Questions
_Questions this graph is uniquely positioned to answer:_

- **Why does `Workspace` connect `chat.rs` to `web/api.rs`, `provider.rs`, `src/main.rs`, `lua.rs`, `agent/mod.rs`, `workspace.rs`, `ToolFilter`?**
  _High betweenness centrality (0.037) - this node is a cross-community bridge._
- **What connects `zrocore`, `Proposed`, `Approved` to the rest of the system?**
  _37 weakly-connected nodes found - possible documentation gaps or missing edges._
- **Should `modules.rs` be split into smaller, more focused modules?**
  _Cohesion score 0.09852216748768473 - nodes in this community are weakly interconnected._
- **Why does `AppConfig` connect `Store` to `chat.rs`, `web/api.rs`, `src/main.rs`, `web/mod.rs`, `auth.rs`?**
  _High betweenness centrality (0.032) - this node is a cross-community bridge._
- **Should `chat.rs` be split into smaller, more focused modules?**
  _Cohesion score 0.057326007326007324 - nodes in this community are weakly interconnected._
- **Why does `Modules` connect `ask` to `modules.rs`, `chat.rs`, `provider.rs`, `agent/mod.rs`, `folder`, `ToolFilter`, `Module`, `Module`?**
  _High betweenness centrality (0.029) - this node is a cross-community bridge._
- **Should `web/api.rs` be split into smaller, more focused modules?**
  _Cohesion score 0.0822954822954823 - nodes in this community are weakly interconnected._