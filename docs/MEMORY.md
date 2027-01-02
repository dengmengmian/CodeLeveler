# Long-term memory (MindSpace Unified Memory)

[中文](MEMORY.zh-CN.md) · [Documentation index](README.md)

Long-term memory and knowledge are unified in MindSpace. Every effective long-term memory and knowledge body lives in MindSpace Vault Markdown (default `~/Documents/leveler-mindspace/`, memory under `06-Memory/`). Users can view, edit and manage these files directly in CodeLeveler, Obsidian or any Markdown editor. SQLite holds only rebuildable indexes, fingerprints, cursors, job/coordination state and forget-suppression records; deleting rebuildable indexes must recover memory from Markdown alone.

`leveler-memory` remains MindSpace's extraction, classification, update, recall, merge, correction, forget, lifecycle and incremental consolidation capability. There is no second long-term memory store or mirror.

## Layout and scopes

- `06-Memory/<Category>/` — Global
- `06-Memory/Projects/<project-key>/<Category>/` — Project
- `06-Memory/Bots/<bot-id>/<Category>/` — Bot private memory
- `06-Memory/Bots/<bot-id>/Projects/<project-key>/<Category>/` — Bot × Project

Categories: `Profile`, `Preferences`, `Relationships`, `Experiences`, `Decisions`, `Daily`, `Archive`, `General`. Filenames, titles and bodies follow user language; directory names stay stable English. Scope comes from directory path and trusted identity/project context; frontmatter, links, attachments and external edits cannot change scope or grant permissions. Local filesystem permissions differ from application Memory ACL: FullAccess shell remains subject to OS permissions, while recall/listing/managed file reads apply identity scope filtering.

## Writing and automatic learning

- **Explicit remember**: the `memory_remember` tool, `/remember <text>`, CLI `leveler memory remember` and UI actions write real Markdown immediately; no knowledge-document approval is needed and the fact is recallable on the next request/new session/restart. Failures are explicit. Corrections pass `supersedes` so the old note becomes `superseded` history and is never recalled as current; the replacement link is persisted in the new note's `mkp_relations` (`supersedes`). A single fact inside a topic note can be replaced in place with the `memory_correct` tool or `leveler memory correct`, keeping note identity, other facts and history while suppressing the old fact text.
- **Main-Agent learning**: models may call `memory_remember`/`memory_forget` during work; inferred or uncertain material captured in the background stays `draft`/`claimed` until confirmed.
- **Background extraction**: settled turns enter one durable queue and merge at content-independent scheduling boundaries: 25 s quiet window or 60 s maximum delay (a fixed turn count never triggers the extraction model; stable conversational facts are saved proactively by the main Agent through the existing memory tool). A successful typed memory tool marks only the fact it stored as handled: the extraction prompt excludes those facts while other facts in the same turn stay eligible (a partial explicit write never suppresses the rest of the turn). A lone tool-less turn (greeting/plain chat) is deferred to the next turn, explicit `/flush` or restart recovery instead of spending a timer-driven idle model request. Consecutive empty automatic extractions stretch the quiet/maximum-delay boundaries 4x per empty result (quiet capped at 30 minutes, maximum delay at 60 minutes); any extraction that produces observations resets the window, and explicit `/flush` or recovery bypasses the wait. No keyword/length/language filter drops candidates. Semantic equivalence/conflict is judged by the extraction model against bounded active-note candidates supplied in the same existing extraction call: the candidate list is relevance-ranked (generic FTS/BM25 retrieval plus recency backfill within authorized scopes, bounded by byte budget) and renders host references (`cand-N` for a note, `cand-N.M` for one fact line); each observation carries a structured relation (`new`, `duplicate`, `supersedes`, `conflict`) and `existing_ref` copied from that list. The host resolves the reference to path, revision hash and fact-line hash, revalidates scope/lifecycle/version/fact-line presence and applies it (duplicate skipped, fact-level supersede replaces only the referenced line in place, whole-note supersede is only allowed for a single-fact note, conflict kept as a pending draft); an unknown reference, stale revision, missing/ambiguous fact line, whole-note supersede of a multi-fact note or an unrecognized relation keeps the observation as a pending draft instead of creating a contradicting active fact or dropping content. Prose never grants or denies captured-secret use scope; a structured declaration/consent surface is the authority. Text similarity is never used to delete or merge a fact. Capture materializes directly into `06-Memory/` with no second observation mirror.
- **Incremental Dream**: consolidates only automatically learned notes newer than its durable cursor (merge/supersede/archive/noop); user-authored notes are never auto-overwritten; no model call without new content. It reuses the existing scheduler, uses a persisted cross-Host Space lease, and records every Capture/Dream call in the unified Usage Ledger. Dream supports `leveler memory dream --pause/--resume/--cancel/--status`: pause and cancel requests are persisted per Space for other Hosts, and cancel takes effect after the model returns but before apply, never committing stale results. Dream may also propose turning durable notes into knowledge (`promote`): it only creates a pending knowledge proposal for user review through the existing proposal inbox; nothing is written as knowledge and sources stay active until the user accepts, after which sources are archived.

## Lifecycle, correction and forget

States: `draft`, `active`, `superseded`, `expired`, `archived`, `rejected`, `deleted`; `valid_from`/`valid_until` filter time validity. Contradicting notes are never injected as current truth together.

Forget (`memory_forget`, `leveler memory forget --hash`, UI forget) binds the previewed BLAKE3 hash, writes a tombstone plus content/text/path suppression fingerprints, deletes the Vault note and clears search/recall caches; pending Capture/Dream work cannot resurrect it. A later explicit user resupply can restore the fact; automatic paths remain suppressed. Forgetting long-term memory never deletes independent knowledge notes, user-authored Vault documents, raw sessions or external backups; the current session may still contain earlier conversation text. `leveler memory forget --auto-learned` clears only learned notes and keeps user-authored notes.

## Knowledge promotion

Confirmed memory notes can be promoted into a formal knowledge document with `leveler memory promote <paths...> --title ... --content ...`. The knowledge note is created outside `06-Memory/` through the existing user-note commit authority, records `derived_from` relations in `mkp_relations` to its source memories, and the source memories become `archived` so the same fact is not current in two places. Later edits, moves, archives or forgets of the knowledge note never resurrect the archived memories; repeating the same promotion is idempotent and a different existing note at the target path conflicts. Dream/reviewer promotion suggestions reuse the same proposal authority: the user may edit, approve or reject them, a rejected suggestion stays suppressed for the same evidence and content, and accepting it archives the source memories.

## Markdown-only recovery and governance boundary

When the state database is missing, `leveler mindspace recover --vault ... --state ...` rebuilds the Space state and index from Vault Markdown alone: it recognizes `mkp_space`/`mkp_node`/lifecycle/`mkp_relations` and re-adopts notes without rewriting Markdown, refuses a Vault mixing Space ids, and creates an owner-only policy so unknown Bot identities gain no access. Tombstones, suppression fingerprints, ACLs and leases are trusted governance state that Markdown cannot restore; after losing that state across devices, externally re-synced forgotten content cannot be detected. The report states `governance_state_restored = false` and lists automatically learned notes for user reconfirmation.

## Context and recall

Active user-authored core memory enters a small, bounded, byte-stable `## Long-term memory` block in the cached prefix (no timestamps). Captured, inferred and knowledge items reach the model only through the bounded trailing unified recall brief ("MindSpace memory and knowledge recall") with scope labels and an untrusted-data frame. No full-directory dump, no duplicate append on tool loops, no external embedding dependency. Writes/corrections/forgets are reflected on the next request; the stable prefix stays byte-stable when captured notes are added.

## Viewing and management

### TUI

`/memory` lists files, previews, forgets, pauses/resumes memory for this session, runs `/dream`/`/flush` and refreshes the index. `/remember <text>` writes immediately.

### Desktop

`/memory` opens the memory dialog with rollout/pause state, scope counters and files, read-only preview and runtime management actions; `/remember`, `/dream` and `/flush` use the same typed runtime commands.

### CLI

```sh
leveler memory status [--json]
leveler memory list [--scope ...] [--state ...] [--category ...] [--json]
leveler memory show <path> [--json]
leveler memory inspect <path|node-id> [--json]
leveler memory search "<query>" [--limit N] [--json]
leveler memory remember "<text>" [--scope ...] [--category ...] [--supersedes <path>]
leveler memory update <path> [--content ... | --file ...]
leveler memory correct <path> --fact "<old>" --new "<new>" [--json]
leveler memory promote <path...> --title "<title>" [--directory 03-Knowledge] (--content ... | --file ...) [--json]
leveler memory archive <path> / restore <path>
leveler memory forget <path> --hash <BLAKE3> [--fact "<line>"]
leveler memory forget --auto-learned
leveler memory reindex [--json]
leveler memory dream [--pause|--resume|--cancel|--status] [--json]
leveler mindspace recover --vault ... --state ... [--name ...] [--kind ...] [--json]
leveler memory migrate --preview|--apply|--rollback [--json]
```

In-session commands: `/memory`, `/remember <text>`, `/dream`, `/flush`.

## Configuration

```toml
[memory]
rollout = "active"        # off | record_only | shadow | active

[mindspace]
# enabled omitted: enabled by default; first real memory write initializes the default Space
vault_path = "mindspace/vault"     # relative paths stay inside the Leveler home
state_path = "mindspace/state"
space_id = "sp_..."                # optional explicit Space binding
auto_capture = true
auto_dream = true
dream_min_pending = 20
idle_secs = 180
recall_limit = 6
recall_max_bytes = 6144
```

- MindSpace is enabled by default; with `[mindspace]` omitted, the first explicit memory write initializes the default Vault (`~/Documents/leveler-mindspace`) and state (`<LevelerHome>/mindspace`). Explicit `enabled = true` without a valid Vault/Space fails closed; explicit `enabled = false` turns memory and knowledge off and creates nothing, with no hidden legacy fallback.
- `rollout = "off"` or a per-session pause disables capture, Dream and memory context injection, with no memory model requests; existing notes remain viewable in the memory page. `/memory` resumes the session.
- Legacy `~/.leveler/memory` is not read or modified automatically. `leveler memory migrate --preview` reports classification/duplicates/conflicts, `--apply` migrates idempotently with deterministic ids (legacy files untouched, provenance recorded), and `--rollback` forgets unchanged migrated notes.

## MSM + GSA Final v4.0 Architectural Baseline (Frozen)

- **Single Content Authority**: Markdown under `06-Memory/` in the MindSpace Vault remains the sole long-term user memory authority. SQLite stores only operational governance state (ACL, queues, cursors, leases, tombstones, revision history) and rebuildable derived indexes.
- **Fact Lifecycle & Correction Atomicity**: `create_memory_note` pre-validates any `supersedes` target (existence, memory-note identity, scope equality, write authorization, non-deleted status, and on-disk Vault content hash) before committing the replacement note, and verifies the `Superseded` transition outcome so stale or externally edited targets cannot leave dual-active contradictions.
- **Default Lexical Retrieval (GSA-Compliant)**: Turn Recall executes stopword-stripped strict `AND` first, then falls back to an information-theoretic IDF²-gated `OR` query (`TermMatch::AnyGated(0.35)` over a widened rerank pool) with an unseen structured-identifier guard (`df == 0` alphanumeric/hyphenated identifiers never fall back to generic surrounding words), permitting zero recall on unrelated queries (`193/200` empty, `3.5%` irrelevant rate on the 200-case negative matrix).
- **Optional Local Semantic Vector Index**: `leveler_mindspace::semantic_index` provides an opt-in, disabled-by-default SQLite vector index bound to 10 identity fields (`vault_identity`, `scope_identity`, `document_identity`, `fact_identity`, `revision`, `content_hash`, `embedding_model_identity`, `embedding_model_version`, `embedding_dimension`, `index_version`) with scope-prefiltered cosine search and Reciprocal Rank Fusion (`rrf_fuse`). Similarity scores are advisory retrieval signals only and never mutate Markdown, decide fact relations, or bypass ACL/scope checks.
- **Context & Schema Efficiency**: Memory tool schemas and recall framing are kept compact (-59.7% tool description bytes, -49% recall header bytes) without disabling Memory, Skills, MCP, or safety invariants, preserving real-provider Prefix Cache stability (64.26% measured cache hit rate across 211 live requests).
