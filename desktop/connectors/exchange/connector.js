function rates(ctx, args, data) {
  const from = args.from.trim().toUpperCase();
  const to = args.to.toUpperCase().split(/[^A-Z]+/).filter((c) => c && c !== from).join(",");
  const r = ctx.http.get("https://api.frankfurter.dev/v1/latest", {params: {base: from, symbols: to}}).check().json();
  return {
    from, amount: args.amount, date: r.date,
    items: Object.entries(r.rates).map(([currency, rate]) => ({id: currency, currency, rate, value: Math.round(rate * args.amount * 10000) / 10000})),
  };
}
