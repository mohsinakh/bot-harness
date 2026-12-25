// The one door to the harness: the desktop shell, or the test server in a browser.
const shell = window.__TAURI__?.core;
export const desktop = Boolean(shell);
export const mac = /Mac/.test(navigator.platform);

export async function call(command, input = {}) {
  if (shell) {
    try { return await shell.invoke("call", { command, input }); } catch (e) { throw new Error(typeof e === "string" ? e : e?.message ?? "Something went wrong inside the app."); }
  }
  const r = await fetch(`/api/${command}`, { method: "POST", headers: { "x-harness": "1" }, body: JSON.stringify(input) }).catch(() => { throw new Error("The app does not answer."); });
  const body = await r.json();
  if ("error" in body) throw new Error(body.error);
  return body.ok;
}

/** The system's own dialog; in a browser there is none, and the path is typed. */
export const pickFolder = async () => (shell ? shell.invoke("pick_folder") : null);
