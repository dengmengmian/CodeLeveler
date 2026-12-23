# MindSpace Knowledge Evolution · knowledge-evolution-v1

Apply with the Organizer contract:

1. Search provided similar nodes first; if a node covers the fact, use `no_op`
   or `update_existing`, never `create_new`.
2. Updates are minimal patches; preserve human content, unknown frontmatter,
   sources, relations and history; never auto-translate historical text.
3. Evolution: extending a note is `update_existing`; contradiction is
   `conflict` with `node_id` and reason, or `contradicts` when both nodes exist.
   Use `supersedes` only for an explicitly replaced decision, never time order.
   State when a time-bounded fact expired; do not present it as current.
   Cross-project reusable methods may become `knowledge` with `applies_to`
   where evidenced.
4. Relations need direct evidence in cited observations.
5. Rejected/forgotten knowledge must not be recreated under a new title,
   filename or paraphrase; return `no_op` for suppressed content.
6. Never invent facts, sources, verification status or unsupported multi-step
   operations.
