# Graph Report - zro  (2026-12-01)

## Corpus Check
- 50 files · ~59,283 words
- Verdict: corpus is large enough that graph structure adds value.
- Unclassified: 8 file(s) not represented in the graph (top: .woff2 3, (none) 2, .ico 2)

## Summary
- 987 nodes · 2326 edges · 56 communities (37 shown, 19 thin omitted)
- Extraction: 98% EXTRACTED · 2% INFERRED · 0% AMBIGUOUS · INFERRED: 45 edges (avg confidence: 0.8)
- Token cost: 0 input · 0 output

## Graph Freshness
- Built from commit: `3484c8c7`
- Run `git rev-parse HEAD` and compare to check if the graph is stale.
- Run `graphify update .` after code changes (no API cost).

## Community Hubs (Navigation)
- extensions.rs
- chat.rs
- web/api.rs
- auth.rs
- hub.rs
- ProviderConfig
- src/main.rs
- tools/mod.rs
- AppConfig
- Store
- guard.rs
- web/mod.rs
- runs.rs
- tools.rs
- agent/mod.rs
- Api
- src/store.rs
- turn.rs
- oauth.rs
- .on_dispatch
- ExtensionHook
- Architecture — how zrocore fits together
- 5. Recipes
- Core Requirements — the harness
- Extension Requirements — the plugins
- 2. Protocol — JSONL over stdin/stdout
- .with_extensions
- Building an extension
- .respond_stream
- Status
- 4. Messages
- zrocore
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
- provider.rs
- LoginStatus
- .new
- .send
- workspace.rs
- .send
- guard.rs
- Auth
- BaseUrl

## God Nodes (most connected - your core abstractions)
1. `AppState` - 46 edges
2. `ChatManager` - 36 edges
3. `Extensions` - 34 edges
4. `Workspace` - 29 edges
5. `ChatSession` - 28 edges
6. `Store` - 28 edges
7. `AppConfig` - 28 edges
8. `ProviderConfig` - 24 edges
9. `AgentSettings` - 21 edges
10. `Extension` - 18 edges

## Surprising Connections (you probably didn't know these)
- `chats_keep_their_own_folder()` --calls--> `folder()`  [INFERRED]
  src/backend/chat.rs → src/backend/extensions.rs
- `AppState` --references--> `Store`  [INFERRED]
  src/web/mod.rs → src/backend/store.rs
- `get_provider_kinds()` --references--> `KindView`  [INFERRED]
  src/web/api.rs → src/backend/provider.rs
- `oauth_provider()` --references--> `Kind`  [INFERRED]
  src/web/api.rs → src/backend/provider.rs
- `list()` --references--> `Runs`  [EXTRACTED]
  modules/subagent/src/tools.rs → modules/subagent/src/runs.rs

## Import Cycles
- 1-file cycle: `src/backend/chat.rs -> src/backend/chat.rs`
- 1-file cycle: `src/backend/agent/mod.rs -> src/backend/agent/mod.rs`
- 1-file cycle: `src/backend/provider.rs -> src/backend/provider.rs`
- 1-file cycle: `src/backend/store.rs -> src/backend/store.rs`
- 1-file cycle: `src/backend/turn.rs -> src/backend/turn.rs`
- 1-file cycle: `src/backend/workspace.rs -> src/backend/workspace.rs`
- 1-file cycle: `src/backend/config.rs -> src/backend/config.rs`
- 1-file cycle: `src/backend/tools/mod.rs -> src/backend/tools/mod.rs`
- 1-file cycle: `src/backend/bundled.rs -> src/backend/bundled.rs`
- 1-file cycle: `src/web/guard.rs -> src/web/guard.rs`
- 2-file cycle: `src/backend/agent/mod.rs -> src/backend/extensions.rs -> src/backend/agent/mod.rs`

## Communities (56 total, 19 thin omitted)

### Community 0 - "extensions.rs"
Cohesion: 0.06
Nodes (52): a_chats_tool_list_limits_what_the_model_is_offered(), ToolFilter, Allow, a_model_turn_uses_a_plugin_tool_and_the_hook_blocks_a_builtin(), a_plugin_answers_init_tool_and_event(), a_python_folder_starts_python3_on_its_own_file(), a_silent_plugin_times_out(), a_tool_list_can_hide_the_search_tools_and_deferred_tools() (+44 more)

### Community 1 - "chat.rs"
Cohesion: 0.07
Nodes (30): AgentSettings, ToolCallRecord, a_chat_remembers_its_provider_and_model(), a_chats_own_instructions_and_tools_survive_turns_and_restarts(), a_new_chat_uses_the_shared_folder(), a_turn_runs_alone_is_followed_from_the_start_and_saved(), a_turn_that_ran_tools_keeps_them_in_history_and_in_the_store(), announce() (+22 more)

### Community 2 - "web/api.rs"
Cohesion: 0.09
Nodes (72): validate_agent_settings(), PluginList, add_provider(), add_workspace(), bad_request(), chat_cancel_handler(), chat_handler(), chat_stream_handler() (+64 more)

### Community 3 - "auth.rs"
Cohesion: 0.12
Nodes (6): Login, LOGINS, prompt(), PROMPT_WAIT, ShowCode, starting_again_cancels_the_sign_in_that_was_running()

### Community 4 - "hub.rs"
Cohesion: 0.06
Nodes (38): a_server_is_local_or_remote_not_both(), accepts_good_names(), File, FILE, load(), rejects_bad_names_duplicates_and_empty_commands(), save(), server() (+30 more)

### Community 5 - "ProviderConfig"
Cohesion: 0.21
Nodes (8): a_kind_that_needs_a_base_url_refuses_to_build_without_one(), every_kind_builds_a_model_without_touching_the_network(), Kind, kind(), kinds_without_a_model_endpoint_say_so(), KindView, plausible(), ProviderConfig

### Community 6 - "src/main.rs"
Cohesion: 0.05
Nodes (20): port(), build_app(), daemon_pid_path(), DaemonPidFile, detach_server(), existing_daemon_pid(), init_tracing(), main() (+12 more)

### Community 7 - "tools/mod.rs"
Cohesion: 0.10
Nodes (25): bash(), BashArgs, cap_head(), cap_tail(), COMMAND_TIMEOUT, DEFAULT_READ_LINES, edit(), EditArgs (+17 more)

### Community 8 - "AppConfig"
Cohesion: 0.12
Nodes (17): a_provider_is_checked_against_its_kind(), a_provider_list_is_left_alone(), an_old_config_still_loads(), AppConfig, .STORE_KEY, clean_endpoint(), clean_name(), clean_url() (+9 more)

### Community 9 - "Store"
Cohesion: 0.12
Nodes (12): a_chats_own_settings_round_trip_through_the_store(), add_column(), an_older_database_gets_the_new_columns(), json_sessions_are_imported_once(), RESULT_ROLE, SESSION_COLUMNS, session_from_row(), settings_round_trip() (+4 more)

### Community 10 - "guard.rs"
Cohesion: 0.15
Nodes (12): a_bundled_plugin_is_installed_refreshed_and_never_overwrites_someone_elses(), Bundled, install(), install_one(), is_ours(), PLUGINS, write_program(), file() (+4 more)

### Community 11 - "web/mod.rs"
Cohesion: 0.12
Nodes (16): a_chat_can_be_made_hidden_with_its_own_instructions_under_a_parent(), a_plugin_page_can_call_its_plugin(), assets_and_page_are_never_cached_stale(), call(), create_router(), models_can_be_probed_by_kind_before_a_provider_is_saved(), no_cache(), other_sites_cannot_call_the_api() (+8 more)

### Community 12 - "runs.rs"
Cohesion: 0.14
Nodes (9): error_text(), error_text_reads_the_common_shapes(), finish_only_changes_a_running_run(), follow(), read_events(), Run, run(), running_children_are_per_parent() (+1 more)

### Community 13 - "tools.rs"
Cohesion: 0.22
Nodes (16): handle(), main(), reply(), App, caller_depth(), cancel(), init_reply(), list() (+8 more)

### Community 14 - "agent/mod.rs"
Cohesion: 0.10
Nodes (6): DEFAULT_MAIN_PREAMBLE, record(), RESULT_LIMIT, result_text(), unwrap_use_tool(), USE_TOOL

### Community 15 - "Api"
Cohesion: 0.22
Nodes (3): Api, enc(), TIMEOUT

### Community 16 - "src/store.rs"
Cohesion: 0.23
Nodes (16): accepts_good_personas(), Config, CONFIG, default_personas(), ensure_personas(), load_config(), load_personas(), Persona (+8 more)

### Community 17 - "turn.rs"
Cohesion: 0.18
Nodes (3): a_follower_gets_the_past_then_the_live_events_and_can_resume(), Busy, Turn

### Community 18 - "oauth.rs"
Cohesion: 0.25
Nodes (3): failed(), FileStore, write_private()

### Community 20 - "ExtensionHook"
Cohesion: 0.23
Nodes (8): a_tool_filter_allows_only_the_listed_or_denies_only_the_listed(), ExtensionHook, HookDecision, Allow, Block, Modify, HookEvent, Deny

### Community 21 - "Architecture — how zrocore fits together"
Cohesion: 0.20
Nodes (10): 1. The whole picture, 2. Startup, 3. A turn, end to end, 4. History and the tool records, 5. Tools and the workspace, 6. What the browser talks to, 7. Where state lives, 8. Failure behaviour (+2 more)

### Community 22 - "5. Recipes"
Cohesion: 0.20
Nodes (10): 5.1 A tool (Python), 5.2 A guard (Node), 5.3 Rewrite or refuse the user's message (Python), 5.4 Replace a built-in tool, 5.5 Do something after every reply (Python), 5.6 Defer a large tool set (Python), 5.7 Add a page (any language), 5.8 Let a page save a setting (`rpc`) (+2 more)

### Community 23 - "Core Requirements — the harness"
Cohesion: 0.22
Nodes (9): 1. Shape, 2. LLM loop, 3. Built-in tools, 4. The extension seam (host side only), 5. Robustness at the seam, 6. Interfaces the host must expose, 7. Out of scope, Core Requirements — the harness (+1 more)

### Community 24 - "Extension Requirements — the plugins"
Cohesion: 0.22
Nodes (9): 1. Files and placement, 3. Process management, 4. Rig integration (the only two touch points), 5. Errors and logging, 6. Examples, 7. Bundled plugin: MCP, 8. Bundled plugin: Subagents, 9. Out of scope (+1 more)

### Community 25 - "2. Protocol — JSONL over stdin/stdout"
Cohesion: 0.22
Nodes (9): 2.1 `init`, 2.2 `event`, 2.3 `tool`, 2.4 Deferred tools, 2.5 Pages, 2.6 `rpc`, 2.7 Session context and the app's API, 2.8 Per-chat overrides (`POST /api/session`) (+1 more)

### Community 26 - ".with_extensions"
Cohesion: 0.22
Nodes (3): cancelled(), MainAgent, tools()

### Community 27 - "Building an extension"
Cohesion: 0.29
Nodes (7): 1. What a plugin is, 2. Where to put it, 3. The loop every plugin has, 6. Test it before installing, 7. Checklist before you say it works, 8. Limits to respect, Building an extension

### Community 29 - "Status"
Cohesion: 0.33
Nodes (5): Status, Cancelled, Done, Failed, Running

### Community 30 - "4. Messages"
Cohesion: 0.33
Nodes (6): 4.1 `init`: once, at startup, 4.2 `tool`: when the model calls one of your tools, 4.3 `rpc`: when your own page calls you, 4.4 `event`: for each hook you subscribed to, 4.5 `context`: which chat is calling, 4. Messages

### Community 31 - "zrocore"
Cohesion: 0.33
Nodes (6): Docs, Extend it, Run it, Safety, Why, zrocore

### Community 47 - "provider.rs"
Cohesion: 0.12
Nodes (6): an_unusable_provider_fails_the_turn_with_the_reason(), api(), default_kind(), KINDS, NO_TOOLS, OPENAI_COMPATIBLE

### Community 48 - "LoginStatus"
Cohesion: 0.19
Nodes (9): a_failed_flow_reports_why(), a_sign_in_is_pending_with_its_code_then_signed_in(), Logins, LoginState, Failed, Pending, SignedIn, SignedOut (+1 more)

### Community 49 - ".new"
Cohesion: 0.16
Nodes (9): account_models(), Authenticator, ChatGpt, Copilot, is_signed_in(), sign_out(), signed_in(), store() (+1 more)

### Community 51 - "workspace.rs"
Cohesion: 0.15
Nodes (3): PLUGINS, MAX_LISTED_FILES, SKIPPED_DIRS

### Community 53 - "guard.rs"
Cohesion: 0.31
Nodes (4): allowed(), local_host(), only_this_machine_and_its_tailnet_name_are_hosts(), same_origin()

### Community 54 - "Auth"
Cohesion: 0.40
Nodes (4): Auth, ApiKey, None, OAuth

### Community 55 - "BaseUrl"
Cohesion: 0.50
Nodes (4): BaseUrl, Fixed, Optional, Required

## Knowledge Gaps
- **29 isolated node(s):** `None`, `Needed`, `SignedIn`, `Allow`, `Allow` (+24 more)
  These have ≤1 connection - possible missing edges or undocumented components. (Counts symbols only; 262 node(s) total have ≤1 connection when file, concept and rationale nodes are included.)
- **19 thin communities (<3 nodes) omitted from report** — run `graphify query` to explore isolated nodes.

## Suggested Questions
_Questions this graph is uniquely positioned to answer:_

- **Why does `AppConfig` connect `AppConfig` to `chat.rs`, `web/api.rs`, `auth.rs`, `ProviderConfig`, `src/main.rs`, `web/mod.rs`?**
  _High betweenness centrality (0.047) - this node is a cross-community bridge._
- **What connects `None`, `Needed`, `SignedIn` to the rest of the system?**
  _29 weakly-connected nodes found - possible documentation gaps or missing edges._
- **Should `extensions.rs` be split into smaller, more focused modules?**
  _Cohesion score 0.05568039950062422 - nodes in this community are weakly interconnected._
- **Why does `Workspace` connect `tools/mod.rs` to `chat.rs`, `web/api.rs`, `src/main.rs`, `agent/mod.rs`, `workspace.rs`, `.with_extensions`?**
  _High betweenness centrality (0.047) - this node is a cross-community bridge._
- **Should `chat.rs` be split into smaller, more focused modules?**
  _Cohesion score 0.0707618187292984 - nodes in this community are weakly interconnected._
- **Why does `ChatManager` connect `chat.rs` to `extensions.rs`, `web/api.rs`, `src/main.rs`, `tools/mod.rs`, `Store`, `web/mod.rs`, `turn.rs`?**
  _High betweenness centrality (0.040) - this node is a cross-community bridge._
- **Should `web/api.rs` be split into smaller, more focused modules?**
  _Cohesion score 0.08663224325874928 - nodes in this community are weakly interconnected._