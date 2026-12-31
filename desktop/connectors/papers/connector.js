function search(ctx, args, data) {
  const words = args.query.replace(/["():]/g, " ").split(/\s+/).filter((w) => w && !/^(and|or|andnot|the|of|in|on|for|a|an)$/i.test(w));
  const r = ctx.http.get("https://export.arxiv.org/api/query", {params: {
    search_query: words.map((w) => `all:${w}`).join(" AND "), sortBy: args.sort === "best" ? "relevance" : "submittedDate", sortOrder: "descending", max_results: Math.min(args.limit, 50),
  }}).check();
  const since = args.days ? Date.now() - args.days * 86400000 : 0;
  const one = (entry, tag) => ctx.plain((entry.match(new RegExp(`<${tag}[^>]*>([\\s\\S]*?)</${tag}>`)) ?? ["", ""])[1]).replace(/\s+/g, " ").trim();
  const items = r.text.split("<entry>").slice(1).map((e) => {
    const url = one(e, "id").replace(/^http:/, "https:");
    return {
      id: url.split("/abs/").pop().replace(/v\d+$/, ""), title: one(e, "title"), text: one(e, "summary"), url, pdf: url.replace("/abs/", "/pdf/"),
      authors: [...e.matchAll(/<name>([^<]*)<\/name>/g)].map((m) => ctx.plain(m[1])).slice(0, 8).join(", "), published: one(e, "published"),
      category: (e.match(/<arxiv:primary_category[^>]*term="([^"]*)"/) ?? ["", ""])[1],
    };
  }).filter((p) => p.title && Date.parse(p.published) >= since);
  return {items, count: items.length};
}
