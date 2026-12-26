// Each query owns both result pages. Responses can only update the query
// that requested them, even when the same text is entered in another space.
export function createSearch(query) {
  const page = () => ({ hits: [], offset: 0, loading: false, error: null, truncated: false, capped: false });
  return { query: query.trim(), notes: page(), assets: page() };
}

export function loadSearchPage(search, kind, sendQuery, repaint) {
  const page = search[kind];
  if (page.loading || page.capped || (page.offset && !page.truncated)) return;
  page.loading = true;
  page.error = null;
  const fail = error => {
    page.loading = false;
    page.error = error || '搜索失败（结果未知）';
    repaint();
  };
  const type = kind === 'notes' ? 'search_mind_space' : 'search_mind_space_assets';
  sendQuery({ type, query: search.query, limit: 30, offset: page.offset }, data => {
    if (data.error || !Array.isArray(data.page?.items)) return fail(data.error || '搜索不可用');
    const items = data.page.items;
    const identity = hit => kind === 'notes' ? hit.node_id : JSON.stringify([hit.asset_id, hit.chunk_id, hit.chunk_index]);
    const seen = new Set(page.hits.map(identity));
    for (const item of items) {
      const key = identity(item);
      if (seen.has(key)) continue;
      seen.add(key);
      page.hits.push(item);
    }
    // Offsets count raw rows, including duplicates if the index changed.
    // An empty truncated page can indicate the runtime's candidate cap.
    page.offset += items.length;
    page.loading = false;
    page.capped = Boolean(data.page.truncated) && items.length === 0;
    page.truncated = Boolean(data.page.truncated) && !page.capped;
    repaint();
  }, fail);
  repaint();
}

// A search hit includes a snippet, not an absolute offset. Prefer the same
// occurrence when possible and fall back to a visible term for FTS matches.
export function locateExcerpt(text, query, snippet = '') {
  const excerpt = snippet.trim().replace(/…$/, '');
  const at = excerpt ? text.indexOf(excerpt) : -1;
  const tokens = query.trim().split(/\s+/);
  for (const term of [query.trim(), ...tokens]) {
    if (!term) continue;
    const match = new RegExp(term.replace(/[.*+?^$()|[\]\\]/g, '\\$&'), 'iu');
    const local = at >= 0 ? match.exec(excerpt) : null;
    const hit = local || match.exec(text);
    if (hit) {
      const from = (local ? at : 0) + hit.index;
      return { from, to: from + hit[0].length };
    }
  }
  return null;
}
