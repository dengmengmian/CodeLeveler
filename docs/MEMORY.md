# Long-term memory

[中文](MEMORY.zh-CN.md) · [Documentation index](README.md)

CodeLeveler can use saved preferences, project conventions and lessons across sessions. MindSpace stores these notes under `06-Memory/` in your Vault. The default location is `~/Documents/leveler-mindspace/06-Memory/`. You can read and edit the notes in CodeLeveler, Obsidian or any Markdown editor.

## Save and find a memory

In a conversation, enter `/remember Start replies with the conclusion, then explain why`. Once saved, the preference is available on the next request. Open `/memory` to view and manage memories.

To use a preference across projects, you can explicitly save it with global scope from the command line.

```sh
leveler memory remember "Start replies with the conclusion, then explain why" --scope global
leveler memory search "conclusion"
```

Within your access permissions, CodeLeveler selects a small set of active user memories and looks up notes relevant to your question. Conversation recall currently uses lexical matching. If you cannot find a note, try a project name, identifier or exact term from it.

## Who can use a memory?

| Scope | Note directory | Use |
|---|---|---|
| Global | `06-Memory/<Category>/` | Personal preferences across projects |
| Project | `06-Memory/Projects/<project-key>/<Category>/` | Conventions for one project |
| Bot | `06-Memory/Bots/<bot-id>/<Category>/` | Memories for one Bot |
| Bot and project | `06-Memory/Bots/<bot-id>/Projects/<project-key>/<Category>/` | Memories for one Bot in a specific project |

Directory names stay in English. Categories include `Profile`, `Preferences`, `Relationships`, `Experiences`, `Decisions`, `Daily`, `Archive` and `General`. Titles and content can use your preferred language.

Check the destination before moving notes. CodeLeveler determines access from the directory, identity, current project and permissions. Editing properties or adding links cannot grant access. Programs that read files directly are subject to operating system permissions.

## Automatic learning and consolidation

When automatic learning is enabled, CodeLeveler processes new conversation content in batches. It excludes facts you explicitly saved while allowing other information from the same turn to be learned. An isolated turn with no tool use or explicit save normally waits for the next turn. Use `/flush` to request processing of pending content.

Background consolidation (Dream) can merge, replace or archive changed, automatically learned notes. It preserves content you wrote or explicitly saved. Extraction and consolidation can call a model and incur charges. Use `/dream` to start consolidation or `leveler memory dream --status` to check its status.

Uncertain or conflicting information can remain in draft. Suggestions to promote a memory to knowledge require review. After approval and commit, the knowledge note links to its source and the original memory is archived. You can also create a knowledge note directly with `leveler memory promote`.

## Correct, archive or forget?

| Goal | Action | Result |
|---|---|---|
| Update a fact that changed | Correct | Keeps the other facts in the note and retains the previous value as history |
| Temporarily stop using a memory | Archive | Keeps the note available for restoration |
| Remove a fact or note and suppress automatic relearning | Forget | Removes the selected content and records how to recognize it |

On the command line, preview the note with `leveler memory show <path>`. Plain text mode prints its `blake3` digest to standard error. Pass that value with `--hash` when forgetting. If the note changed, preview it again and check its contents. To forget a single fact, also pass `--fact`.

**Forgetting leaves original conversations, independent knowledge notes and external backups intact.** Earlier messages in the current session may still contain the old information. Deleting a file in an external editor does not provide the same protection as forgetting. You can explicitly save a fact again if you want to remember it later.

## Moving devices and recovering notes

**When moving devices, use a MindSpace backup that includes state data. Check permissions and forget records after restoring.** Syncing only Markdown transfers note content but leaves behind access policies and protections against relearning forgotten information.

- If the notes are intact and the search index needs rebuilding, use `leveler memory reindex`.
- If the state database is missing and no full backup is available, `leveler mindspace recover` can rebuild a Space and index from existing Markdown. It refuses to merge notes with conflicting Space identities.
- If the report shows `governance_state_restored = false`, review access grants and automatically learned notes. External sync can bring back files containing forgotten information the system can no longer recognize.

To migrate from `~/.leveler/memory`, run `leveler memory migrate --preview` to check for duplicates and conflicts before using `--apply`. The original files remain unchanged. Use `--rollback` to withdraw migrated notes you have not edited since migration.

## Command reference

Replace angle-bracketed placeholders with actual values. Square brackets indicate optional arguments. See `leveler memory --help` for the full command list.

```text
leveler memory status [--json]
leveler memory list [--scope ...] [--state ...] [--category ...] [--json]
leveler memory show <path> [--json]
leveler memory inspect <path|node-id> [--json]
leveler memory search "<query>" [--limit N] [--json]
leveler memory remember "<text>" [--scope ...] [--category ...] [--supersedes <path>]
leveler memory update <path> [--content ... | --file ...]
leveler memory correct <path> --fact "<old>" --new "<new>" [--json]
leveler memory promote <path...> --title "<title>" [--directory 03-Knowledge] (--content ... | --file ...) [--json]
leveler memory archive <path>
leveler memory restore <path>
leveler memory forget <path> --hash <BLAKE3> [--fact "<line>"]
leveler memory forget --auto-learned
leveler memory reindex [--json]
leveler memory dream [--pause|--resume|--cancel|--status] [--json]
leveler mindspace recover --vault ... --state ... [--name ...] [--kind ...] [--json]
leveler memory migrate --preview|--apply|--rollback [--json]
```

`leveler memory forget --auto-learned` forgets automatically learned memories in bulk. To remove just one note, specify its path and hash.

## Configuration

MindSpace is enabled by default. If you omit `[mindspace]`, the first explicit save initializes the default Space. This example shows how to configure learning, consolidation and recall.

```toml
[memory]
rollout = "active"        # off | record_only | shadow | active

[mindspace]
auto_capture = true
auto_dream = true
dream_min_pending = 20
idle_secs = 180
recall_limit = 6
recall_max_bytes = 6144
retrieval_mode = "auto"   # lexical | auto | hybrid
```

Use `vault_path` and `state_path` to choose where notes and state are stored. Relative paths resolve under the CodeLeveler home directory. Use `space_id` to select an existing Space.

Set `retrieval_mode = "auto"` (default) to use local offline hybrid retrieval whenever a local multilingual embedding model is installed under your MindSpace state directory (or specified via `embedding_model_dir`), with automatic zero-network fallback to lexical search when absent. Set `retrieval_mode = "lexical"` to stay strictly lexical without loading any embedding model.

Set `rollout = "off"` under `[memory]` or `enabled = false` under `[mindspace]` to disable memory consistently across surfaces; explicit disables always take precedence over defaults, and forgetting a note removes both the Vault note and its derived index entries.
