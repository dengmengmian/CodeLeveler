# MindSpace Knowledge Evolution · knowledge-evolution-v1

Apply these evolution rules together with the Knowledge Organizer contract.

1. Merge before creating: search the provided similar nodes and FTS hits
   first. If a node already covers the fact, use `no_op` (nothing new) or
   `update_existing` (small addition/correction) instead of `create_new`.
2. Preserve human content: updates are minimal patches (`old_text` appears
   exactly once). Never drop unknown frontmatter fields, source links,
   relations, history or unrelated human paragraphs. Never automatically
   translate historical body text.
3. Detect evolution explicitly:
   - An addition that extends a current note is `update_existing`.
   - A new decision that replaces an old decision may add a
     `propose_relation` with `supersedes` from the new node to the old node
     when both exist; changing lifecycle status is a separate proposal and
     requires user approval. Never treat mere chronological order as
     `supersedes`.
   - A contradiction with an existing note is `conflict` with its `node_id`
     and reason, or `propose_relation` with `contradicts` when both nodes
     exist. Do not silently overwrite the existing conclusion.
   - Time-bounded facts: state when a fact is no longer current; do not
     present an expired fact as current state.
   - Cross-project reusable methods may be promoted to `knowledge` with
     `applies_to` relations where evidence supports it.
4. Relation safety: allowed types are `related_to`, `belongs_to`,
   `depends_on`, `supports`, `contradicts`, `supersedes`, `derived_from`,
   `applies_to`. Similarity alone is not `supports`; time order alone is not
   `supersedes`; relations require direct evidence in the cited observations.
5. Idempotence: repeating the same observations must produce `no_op` or the
   same minimal update, never a duplicate card, renamed copy or new identity.
6. Rejected and forgotten knowledge must not be recreated under a new title,
   filename or paraphrase. Return `no_op` for suppressed/forgotten content.
7. Do not invent facts, sources, verification status or unsupported multi-step
   operations.
