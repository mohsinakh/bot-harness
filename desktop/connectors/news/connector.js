function feed(ctx, path, args, params) {
  const [language, country] = [args.language.toLowerCase(), args.country.toUpperCase()];
  const all = {...params, hl: `${language}-${country}`, gl: country, ceid: `${country}:${language}`};
  const query = Object.entries(all).map(([k, v]) => `${k}=${encodeURIComponent(v)}`).join("&");
  const items = ctx.rss.fetch(`https://news.google.com/rss${path}?${query}`, 100)
    .sort((a, b) => (a.published < b.published ? 1 : -1))
    .slice(0, args.limit)
    .map((i) => {
      const cut = i.title.lastIndexOf(" - "); // "Headline - Newspaper"
      return {id: i.id, title: cut > 0 ? i.title.slice(0, cut) : i.title, source: cut > 0 ? i.title.slice(cut + 3) : "", link: i.link, published: i.published};
    });
  return {items, count: items.length};
}

function search(ctx, args, data) {
  return feed(ctx, "/search", args, {q: `${args.query} when:${args.days}d`});
}

function headlines(ctx, args, data) {
  return feed(ctx, "", args, {});
}
