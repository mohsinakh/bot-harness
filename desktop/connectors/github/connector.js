const API = "https://api.github.com";

function headers(ctx) {
  const key = ctx.secret("GITHUB_TOKEN");
  const common = {accept: "application/vnd.github+json", "x-github-api-version": "2022-11-28"};
  return key ? {...common, authorization: `Bearer ${key}`} : common;
}

function get(ctx, path, params) {
  return ctx.http.get(API + path, {params, headers: headers(ctx)}).check().json();
}

function search_issues(ctx, args, data) {
  const found = get(ctx, "/search/issues", {q: args.query, sort: args.sort, order: "desc", per_page: Math.min(args.limit, 100)});
  const items = found.items.map((i) => ({
    id: String(i.id), number: i.number, title: i.title, text: (i.body ?? "").slice(0, 2000), url: i.html_url, state: i.state, author: i.user?.login ?? "",
    labels: i.labels.map((l) => l.name), comments: i.comments, created: i.created_at, updated: i.updated_at, is_pull_request: Boolean(i.pull_request),
  }));
  return {items, count: items.length, total: found.total_count};
}

function search_repositories(ctx, args, data) {
  const found = get(ctx, "/search/repositories", {q: args.query, sort: "stars", per_page: Math.min(args.limit, 100)});
  return {total: found.total_count, items: found.items.map((r) => ({
    id: String(r.id), title: r.full_name, about: r.description ?? "", url: r.html_url, stars: r.stargazers_count, language: r.language ?? "", pushed: r.pushed_at,
  }))};
}

function releases(ctx, args, data) {
  return {items: get(ctx, `/repos/${args.repo}/releases`, {per_page: args.limit}).map((r) => ({
    id: String(r.id), title: r.name || r.tag_name, tag: r.tag_name, text: (r.body ?? "").slice(0, 3000), url: r.html_url, published: r.published_at,
  }))};
}

function comment(ctx, args, data) {
  const items = (data.items ?? []).filter((i) => i.number && i.llm?.text).map((i) => {
    const r = ctx.http.post(`${API}/repos/${args.repo}/issues/${i.number}/comments`, {json: {body: i.llm.text}, headers: headers(ctx)}).check();
    return {id: i.id, title: i.title, url: r.json().html_url ?? ""};
  });
  return {items, count: items.length};
}
