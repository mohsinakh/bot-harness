const API = "https://hn.algolia.com/api/v1/search";

function story(h) {
  const discussion = `https://news.ycombinator.com/item?id=${h.objectID}`;
  return {
    id: h.objectID, title: h.title, url: h.url || discussion, points: h.points || 0, comments: h.num_comments || 0,
    author: h.author, published: new Date(h.created_at_i * 1000).toISOString(), discussion,
  };
}

function stories(ctx, params) {
  const hits = ctx.http.get(API, {params}).check().json().hits.filter((h) => h.title);
  return {items: hits.map(story), count: hits.length};
}

function search(ctx, args, data) {
  const since = Math.floor(Date.now() / 1000) - args.days * 86400;
  return stories(ctx, {query: args.query, tags: "story", hitsPerPage: args.limit, numericFilters: `created_at_i>${since}`});
}

function front_page(ctx, args, data) {
  return stories(ctx, {tags: "front_page", hitsPerPage: args.limit});
}
