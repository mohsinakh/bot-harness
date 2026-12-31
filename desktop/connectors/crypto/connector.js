const API = "https://api.coingecko.com/api/v3";

function prices(ctx, args, data) {
  const names = args.coins.split(",").map((c) => c.trim()).filter(Boolean).slice(0, 10);
  const ids = names.map((name) => {
    const found = ctx.http.get(`${API}/search`, {params: {query: name}}).check().json().coins ?? [];
    const same = found.filter((c) => [c.id, c.name, c.symbol].some((x) => x?.toLowerCase() === name.toLowerCase()));
    return (same[0] ?? found[0])?.id; // the search lists the largest first
  }).filter(Boolean);
  if (!ids.length) return {items: [], count: 0, note: `No coin is called ${args.coins}.`};
  const currency = args.currency.toLowerCase();
  const items = ctx.http.get(`${API}/coins/markets`, {params: {vs_currency: currency, ids: [...new Set(ids)].join(","), price_change_percentage: "24h,7d"}}).check().json().map((c) => ({
    id: c.id, title: `${c.name}: ${c.current_price} ${currency.toUpperCase()}`, symbol: c.symbol, price: c.current_price, currency, change_24h: c.price_change_percentage_24h_in_currency, change_7d: c.price_change_percentage_7d_in_currency,
    market_cap: c.market_cap, updated: c.last_updated, url: `https://www.coingecko.com/en/coins/${c.id}`,
  }));
  return {items, count: items.length};
}
