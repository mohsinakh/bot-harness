function search(ctx, args, data) {
  const site = `https://${args.language.toLowerCase().replace(/[^a-z-]/g, "")}.wikipedia.org`;
  const pages = ctx.http.get(`${site}/w/api.php`, {params: {
    action: "query", format: "json", formatversion: 2, generator: "search", gsrsearch: args.query, gsrlimit: Math.min(args.limit, 10),
    prop: "extracts", exintro: 1, explaintext: 1, exlimit: "max",
  }}).check().json().query?.pages ?? [];
  const items = pages.sort((a, b) => a.index - b.index).map((p) => ({
    id: String(p.pageid), title: p.title, text: (p.extract ?? "").slice(0, 3000), url: `${site}/wiki/${encodeURIComponent(p.title.replace(/ /g, "_"))}`,
  }));
  return {items, count: items.length};
}
