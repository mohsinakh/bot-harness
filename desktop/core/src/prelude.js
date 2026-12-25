// Runs before every script. `host` is the only way out of the interpreter, and only the functions below can reach it.
(host, input) => {
  const { args, data, settings, dry_run, function: name } = JSON.parse(input);
  const { parse, stringify } = JSON;

  class HostError extends Error {}
  HostError.prototype.name = "HostError";
  const ask = (op, ...given) => {
    const r = parse(host(op, stringify(given)));
    if ("error" in r) {
      const e = new HostError(r.error);
      e.network = r.network;
      throw e;
    }
    return r.ok;
  };

  const answer = (r) => Object.freeze({
    url: r.url, status: r.status, ok: r.status > 0 && r.status < 400, headers: r.headers, text: r.text,
    json() {
      this.failure();
      try {
        return parse(r.text);
      } catch {
        if (!r.text.trim() && r.status < 400) throw new HostError(`${r.url} answered ${r.status} with nothing. The website has no data for this address, which often means that it does not cover what is asked. Return items: [] and a field note that says so.`);
        throw new HostError(`${r.url} answered ${r.status} with text that is not JSON: ${stringify(r.text.trim().slice(0, 200))}. Call r.check() before r.json().`);
      }
    },
    plain: () => ask("plain", r.text),
    failure() {
      if (r.failure) throw new HostError(r.failure);
    },
    check() {
      this.failure();
      if (this.ok) return this;
      const hint = r.status === 401 || r.status === 403 ? " Check how this website expects the key; if that is right, the key itself is wrong." : "";
      const later = [429, 500, 502, 503, 504].includes(r.status) ? "Network problem: " : "";
      throw new HostError(`${later}${r.url} answered with status ${r.status}: ${stringify(r.text.trim().slice(0, 200))}.${hint}`);
    },
  });

  const day = (d) => `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, "0")}-${String(d.getDate()).padStart(2, "0")}`;
  const log = (...parts) => ask("log", parts.map((p) => (typeof p === "string" ? p : stringify(p) ?? String(p))).join(" "));
  const send = (method) => (url, options) => answer(ask("send", method, url, options));
  const ctx = {
    settings: Object.freeze(settings), dry_run, today: day(new Date()), log,
    date: (d) => day(new Date(d)),
    secret: (key) => ask("secret", key),
    plain: (html) => ask("plain", html),
    state: {
      get: (key, otherwise = null) => ask("recall", key) ?? otherwise,
      set: (key, value) => void ask("remember", key, value instanceof Set ? [...value] : value),
    },
    http: {
      get: (url, options) => answer(ask("get", url, options)),
      getMany: (urls, options) => ask("getMany", urls, options).map(answer),
      post: send("POST"), put: send("PUT"), patch: send("PATCH"), delete: send("DELETE"),
    },
    rss: { fetch: (url, limit) => ask("feed", url, limit) },
    files: {
      list: (folder, path = "") => ask("list", folder, path),
      read: (folder, path) => ask("read", folder, path),
      write: (folder, path, text, options) => ask("write", folder, path, text, options),
    },
    mcp: { call: (tool, given = {}) => ask("tool", tool, given) },
  };
  for (const part of Object.values(ctx)) if (typeof part === "object") Object.freeze(part);
  Object.freeze(ctx);
  globalThis.console = Object.freeze({ log, info: log, warn: log, error: log, debug: log });

  const found = globalThis[name] ?? (0, eval)(`typeof ${name} === "function" ? ${name} : undefined`);
  if (typeof found !== "function") throw new HostError(`The file must define function ${name}(ctx, args, data).`);
  const plain = (key, value) => (value instanceof Set ? [...value] : value instanceof Map ? Object.fromEntries(value) : value);
  return Promise.resolve(found(ctx, args, data)).then((result) => stringify(result, plain));
}
