# Graph Report - zro  (2026-12-03)

## Corpus Check
- 67 files · ~75,401 words
- Verdict: corpus is large enough that graph structure adds value.
- Unclassified: 8 file(s) not represented in the graph (top: .woff2 3, (none) 2, .ico 2)

## Summary
- 1193 nodes · 2805 edges · 74 communities (44 shown, 30 thin omitted)
- Extraction: 98% EXTRACTED · 2% INFERRED · 0% AMBIGUOUS · INFERRED: 62 edges (avg confidence: 0.8)
- Token cost: 0 input · 0 output

## Graph Freshness
- Built from commit: `e8ed258b`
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
- pathbuf
- Store
- guard.rs
- web/mod.rs
- tools.rs
- AppConfig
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
- InstructionsMode
- src/config.rs
- Auth
- ModuleHook
- Modules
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
- src/main.rs
- .on_dispatch
- Hub
- .respond_stream
- Module Requirements — the modules
- 5. Recipes
- 2. Protocol — JSONL over stdin/stdout
- Building a module
- 4. Messages
- zro-improve
- MainAgent
- Value
- .send
- Backend
- Kind
- run_interactive
- ProviderConfig
- tools
- BaseUrl
- zro-skills

## God Nodes (most connected - your core abstractions)
1. `AppState` - 52 edges
2. `Modules` - 40 edges
3. `ChatManager` - 39 edges
4. `ChatSession` - 30 edges
5. `Store` - 28 edges
6. `AppConfig` - 26 edges
7. `ProviderConfig` - 25 edges
8. `Workspace` - 25 edges
9. `Module` - 21 edges
10. `folder()` - 21 edges

## Surprising Connections (you probably didn't know these)
- `pick_provider()` --calls--> `find()`  [INFERRED]
  src/backend/chat.rs → modules/skills/src/main.rs
- `chats_keep_their_own_folder()` --calls--> `folder()`  [INFERRED]
  src/backend/chat.rs → src/backend/modules.rs
- `workspaces_are_listed_defaulted_removed_and_picked_per_chat()` --calls--> `folder()`  [INFERRED]
  src/web/mod.rs → src/backend/modules.rs
- `get_scripts()` --references--> `Script`  [INFERRED]
  src/web/api.rs → src/backend/lua.rs
- `get_provider_kinds()` --references--> `KindView`  [INFERRED]
  src/web/api.rs → src/backend/provider.rs

## Import Cycles
- 1-file cycle: `src/backend/bundled.rs -> src/backend/bundled.rs`
- 1-file cycle: `src/backend/chat.rs -> src/backend/chat.rs`
- 1-file cycle: `src/backend/agent/mod.rs -> src/backend/agent/mod.rs`
- 1-file cycle: `src/backend/provider.rs -> src/backend/provider.rs`
- 1-file cycle: `src/backend/store.rs -> src/backend/store.rs`
- 1-file cycle: `src/backend/turn.rs -> src/backend/turn.rs`
- 1-file cycle: `src/backend/workspace.rs -> src/backend/workspace.rs`
- 1-file cycle: `src/backend/config.rs -> src/backend/config.rs`
- 1-file cycle: `src/web/guard.rs -> src/web/guard.rs`
- 2-file cycle: `src/backend/agent/mod.rs -> src/backend/modules.rs -> src/backend/agent/mod.rs`

## Communities (74 total, 30 thin omitted)

### Community 0 - "modules.rs"
Cohesion: 0.10
Nodes (19): a_python_folder_starts_python3_on_its_own_file(), an_empty_folder_explains_what_is_missing(), BASIC, CALL_TIMEOUT, INIT_TIMEOUT, launcher(), load_all(), MAX_TOOL_SECONDS (+11 more)

### Community 1 - "chat.rs"
Cohesion: 0.05
Nodes (39): AgentSettings, ToolCallRecord, a_chat_remembers_its_provider_and_model(), a_chat_reports_its_context_and_compacts_to_a_summary(), a_chats_own_instructions_and_tools_survive_turns_and_restarts(), a_nearly_full_chat_is_compacted_before_its_next_turn(), a_new_chat_uses_the_shared_folder(), a_turn_runs_alone_is_followed_from_the_start_and_saved() (+31 more)

### Community 2 - "web/api.rs"
Cohesion: 0.08
Nodes (81): validate_agent_settings(), ModuleList, add_provider(), add_workspace(), bad_request(), change_script(), chat_cancel_handler(), chat_handler() (+73 more)

### Community 3 - "state.rs"
Cohesion: 0.06
Nodes (41): Api, FIX_INSTRUCTIONS, INSTRUCTIONS, MAX_PROPOSALS, parse(), POLLS, prompt(), Proposal (+33 more)

### Community 4 - "hub.rs"
Cohesion: 0.12
Nodes (10): CALL_DEADLINE, connect(), connect_local(), connect_remote(), Live, handshake!, MAX_PENDING, Pending (+2 more)

### Community 5 - "provider.rs"
Cohesion: 0.12
Nodes (5): an_unusable_provider_fails_the_turn_with_the_reason(), default_kind(), each_compatible_kind_calls_its_own_route(), NO_TOOLS, OPENAI_COMPATIBLE

### Community 6 - "src/main.rs"
Cohesion: 0.17
Nodes (8): MenuAction, Exit, Hide, ServerInfo, ServerStatus, Running, Stopped, TerminalMenu

### Community 7 - "lua.rs"
Cohesion: 0.07
Nodes (39): a_runaway_script_or_command_is_stopped_and_others_run_beside_it(), a_script_change_is_checked_swapped_and_restorable(), a_script_reaches_files_only_inside_the_chats_folder(), answer(), call(), cap_head(), cap_tail(), check() (+31 more)

### Community 9 - "Store"
Cohesion: 0.11
Nodes (10): ADVERTISED, a_chats_own_settings_round_trip_through_the_store(), RESULT_ROLE, SESSION_COLUMNS, session_from_row(), settings_round_trip(), Store, StoredSession (+2 more)

### Community 10 - "guard.rs"
Cohesion: 0.08
Nodes (20): a_bundled_module_is_installed_refreshed_and_never_overwrites_someone_elses(), a_module_without_a_page_is_still_refreshed(), Bundled, install(), install_one(), install_scripts(), is_ours(), MARKER (+12 more)

### Community 11 - "web/mod.rs"
Cohesion: 0.11
Nodes (17): a_chat_can_be_made_hidden_with_its_own_instructions_under_a_parent(), a_module_page_can_call_its_module(), a_tool_can_be_run_in_a_chat_from_outside_a_turn(), assets_and_page_are_never_cached_stale(), call(), create_router(), models_can_be_probed_by_kind_before_a_provider_is_saved(), module_pages_are_served_from_web_and_nothing_else() (+9 more)

### Community 12 - "tools.rs"
Cohesion: 0.09
Nodes (30): handle(), main(), reply(), error_text(), error_text_reads_the_common_shapes(), finish_only_changes_a_running_run(), follow(), read_events() (+22 more)

### Community 13 - "AppConfig"
Cohesion: 0.16
Nodes (10): a_provider_is_checked_against_its_kind(), AppConfig, .STORE_KEY, clean_endpoint(), clean_name(), clean_url(), DEFAULT_PORT, providers_are_added_changed_defaulted_and_never_emptied() (+2 more)

### Community 14 - "agent/mod.rs"
Cohesion: 0.10
Nodes (4): DEFAULT_MAIN_PREAMBLE, RESULT_LIMIT, result_text(), USE_TOOL

### Community 15 - "memory/src/store.rs"
Cohesion: 0.06
Nodes (38): Api, capture(), head(), INSTRUCTIONS, Learned, MAX_FACTS, MAX_INPUT_CHARS, parse() (+30 more)

### Community 16 - "workspace.rs"
Cohesion: 0.20
Nodes (3): expand_home(), MAX_LISTED_FILES, SKIPPED_DIRS

### Community 17 - "folder"
Cohesion: 0.21
Nodes (13): a_model_turn_uses_a_module_tool_and_the_hook_blocks_a_builtin(), a_module_answers_init_tool_and_event(), a_tool_list_can_hide_the_search_tools_and_deferred_tools(), before_turn_context_rides_beside_the_message(), cancel_interrupts_a_slow_tool(), deferred_tools_are_found_with_tool_search_and_run_with_use_tool(), folder(), module_tools_stand_alone_and_replace_built_ins_of_the_same_name() (+5 more)

### Community 18 - "oauth.rs"
Cohesion: 0.25
Nodes (3): failed(), FileStore, write_private()

### Community 19 - "subagent/src/store.rs"
Cohesion: 0.10
Nodes (28): find(), handle(), loaded(), main(), MAX_DESCRIPTION_CHARS, MAX_SKILL_BYTES, parse(), RESERVED (+20 more)

### Community 21 - "Architecture — how zrocore fits together"
Cohesion: 0.20
Nodes (10): 1. The whole picture, 2. Startup, 3. A turn, end to end, 4. History and the tool records, 5. Tools and the workspace, 6. What the browser talks to, 7. Where state lives, 8. Failure behaviour (+2 more)

### Community 22 - "auth.rs"
Cohesion: 0.06
Nodes (25): a_failed_flow_reports_why(), a_sign_in_is_pending_with_its_code_then_signed_in(), account_models(), Authenticator, ChatGpt, Copilot, is_signed_in(), Login (+17 more)

### Community 23 - "Core Requirements — the harness"
Cohesion: 0.22
Nodes (9): 1. Shape, 2. LLM loop, 3. Tools, 4. The module seam (host side only), 5. Robustness at the seam, 6. Interfaces the host must expose, 7. Out of scope, Core Requirements — the harness (+1 more)

### Community 24 - "Module"
Cohesion: 0.22
Nodes (8): a_silent_module_times_out(), EventReply, folder_name(), module_calls_queue_and_stay_in_step_after_one_is_abandoned(), RpcReply, the_tool_timeout_comes_from_init_and_is_clamped(), truncate(), with_context()

### Community 25 - "InstructionsMode"
Cohesion: 0.67
Nodes (3): InstructionsMode, Append, Replace

### Community 26 - "src/config.rs"
Cohesion: 0.32
Nodes (12): a_server_is_local_or_remote_not_both(), accepts_good_names(), File, FILE, load(), rejects_bad_names_duplicates_and_empty_commands(), save(), server() (+4 more)

### Community 27 - "Auth"
Cohesion: 0.40
Nodes (4): Auth, Needed, None, SignedIn

### Community 28 - "ModuleHook"
Cohesion: 0.23
Nodes (8): a_tool_filter_allows_only_the_listed_or_denies_only_the_listed(), HookDecision, Allow, Block, Modify, HookEvent, ModuleHook, Deny

### Community 29 - "Modules"
Cohesion: 0.14
Nodes (11): a_chats_tool_list_limits_what_the_model_is_offered(), ToolFilter, Allow, basic(), InitReply, Module, module_tool(), ModuleInstructions (+3 more)

### Community 30 - "ask"
Cohesion: 0.26
Nodes (6): ask(), decide(), Verdict, Allow, Block, Modify

### Community 31 - "zro"
Cohesion: 0.29
Nodes (7): Bundled, Docs, Extend it in twenty lines, Safe to leave running, Try it, What you get, zro

### Community 47 - "src/main.rs"
Cohesion: 0.18
Nodes (5): DEFAULT_HOST, daemon_pid_path(), existing_daemon_pid(), server_is_reachable(), stop_daemon()

### Community 48 - ".on_dispatch"
Cohesion: 0.19
Nodes (3): record(), tool_call(), unwrap_use_tool()

### Community 49 - "Hub"
Cohesion: 0.29
Nodes (7): Hub, Server, handle(), init_reply(), main(), rpc(), status()

### Community 52 - "Module Requirements — the modules"
Cohesion: 0.14
Nodes (14): 10. Bundled module: Improve, 11. Improve and Lua tools, 12. Lua modules, 13. Bundled module: Skills, 14. Out of scope, 1. Files and placement, 3. Process management, 4. Rig integration (the only two touch points) (+6 more)

### Community 53 - "5. Recipes"
Cohesion: 0.20
Nodes (10): 5.1 A tool (Python), 5.2 A guard (Node), 5.3 Rewrite or refuse the user's message (Python), 5.4 Replace a `basic` tool, 5.5 Do something after every reply (Python), 5.6 Defer a large tool set (Python), 5.7 Add a page (any language), 5.8 Let a page save a setting (`rpc`) (+2 more)

### Community 54 - "2. Protocol — JSONL over stdin/stdout"
Cohesion: 0.22
Nodes (9): 2.1 `init`, 2.2 `event`, 2.3 `tool`, 2.4 Deferred tools, 2.5 Pages, 2.6 `rpc`, 2.7 Session context and the app's API, 2.8 Per-chat overrides (`POST /api/session`) (+1 more)

### Community 55 - "Building a module"
Cohesion: 0.25
Nodes (8): 0. Start here: a Lua module, 1. What a module is, 2. Where to put it, 3. The loop every module has, 6. Test it before installing, 7. Checklist before you say it works, 8. Limits to respect, Building a module

### Community 56 - "4. Messages"
Cohesion: 0.33
Nodes (6): 4.1 `init`: once, at startup, 4.2 `tool`: when the model calls one of your tools, 4.3 `rpc`: when your own page calls you, 4.4 `event`: for each hook you subscribed to, 4.5 `context`: which chat is calling, 4. Messages

### Community 59 - "Value"
Cohesion: 0.25
Nodes (5): content_text(), joins_text_and_marks_other_parts(), needs_sign_in(), Tool, tools_of()

### Community 61 - "Backend"
Cohesion: 0.50
Nodes (3): Backend, Lua, Process

### Community 68 - "Kind"
Cohesion: 0.18
Nodes (9): api(), Auth, ApiKey, None, OAuth, every_kind_builds_a_model_without_touching_the_network(), Kind, KINDS (+1 more)

### Community 69 - "run_interactive"
Cohesion: 0.23
Nodes (8): port(), build_app(), DaemonPidFile, detach_server(), init_tracing(), main(), run_daemon(), run_interactive()

### Community 70 - "ProviderConfig"
Cohesion: 0.33
Nodes (5): a_kind_that_needs_a_base_url_refuses_to_build_without_one(), kind(), kinds_without_a_model_endpoint_say_so(), plausible(), ProviderConfig

### Community 72 - "BaseUrl"
Cohesion: 0.50
Nodes (4): BaseUrl, Fixed, Optional, Required

## Knowledge Gaps
- **38 isolated node(s):** `zrocore`, `zro-skills`, `Append`, `Replace`, `Lua` (+33 more)
  These have ≤1 connection - possible missing edges or undocumented components. (Counts symbols only; 333 node(s) total have ≤1 connection when file, concept and rationale nodes are included.)
- **30 thin communities (<3 nodes) omitted from report** — run `graphify query` to explore isolated nodes.

## Suggested Questions
_Questions this graph is uniquely positioned to answer:_

- **Why does `Modules` connect `Modules` to `modules.rs`, `chat.rs`, `tools`, `agent/mod.rs`, `folder`, `Module`, `MainAgent`, `ask`?**
  _High betweenness centrality (0.049) - this node is a cross-community bridge._
- **What connects `zrocore`, `zro-skills`, `Append` to the rest of the system?**
  _38 weakly-connected nodes found - possible documentation gaps or missing edges._
- **Should `modules.rs` be split into smaller, more focused modules?**
  _Cohesion score 0.0960591133004926 - nodes in this community are weakly interconnected._
- **Why does `ChatManager` connect `chat.rs` to `web/api.rs`, `Store`, `web/mod.rs`, `src/main.rs`, `Modules`?**
  _High betweenness centrality (0.044) - this node is a cross-community bridge._
- **Should `chat.rs` be split into smaller, more focused modules?**
  _Cohesion score 0.05009481668773704 - nodes in this community are weakly interconnected._
- **Why does `AppConfig` connect `AppConfig` to `chat.rs`, `web/api.rs`, `ProviderConfig`, `Store`, `web/mod.rs`, `src/main.rs`, `auth.rs`?**
  _High betweenness centrality (0.039) - this node is a cross-community bridge._
- **Should `web/api.rs` be split into smaller, more focused modules?**
  _Cohesion score 0.08064516129032258 - nodes in this community are weakly interconnected._