const API = "https://api.stackexchange.com/2.3";

function search(ctx, args, data) {
  const get = (path, params) => ctx.http.get(API + path, {params: {site: args.site, filter: "withbody", ...params}}).check().json().items ?? [];
  const found = get("/search/advanced", {q: args.query, sort: "relevance", order: "desc", pagesize: Math.min(args.limit, 30)});
  const best = new Map();
  const answered = found.filter((q) => q.answer_count > 0).map((q) => q.question_id);
  if (answered.length) {
    for (const a of get(`/questions/${answered.join(";")}/answers`, {sort: "votes", order: "desc", pagesize: 100})) {
      const old = best.get(a.question_id);
      if (!old || a.is_accepted && a.score * 3 >= old.score) best.set(a.question_id, a);
    }
  }
  const items = found.map((q) => {
    const a = best.get(q.question_id);
    const answer = a ? `\n\nBest answer (${a.score} votes, ${new Date(a.creation_date * 1000).toISOString().slice(0, 10)}):\n${ctx.plain(a.body).slice(0, 2500)}` : "\n\nNo answer yet.";
    return {id: String(q.question_id), title: ctx.plain(q.title), text: ctx.plain(q.body).slice(0, 1200) + answer, url: q.link, score: q.score, answers: q.answer_count, tags: q.tags, published: new Date(q.creation_date * 1000).toISOString()};
  });
  return {items, count: items.length};
}
