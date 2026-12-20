"use strict";
if (window.top === window && location.origin === "https://tauri.localhost") {
  const $ = (id) => document.getElementById(id);
  const invoke = (cmd, args) => window.__TAURI_INTERNALS__.invoke(cmd, args);
  async function work(task) {
    const message = $("message");
    message.className = "";
    message.textContent = "Working…";
    document.querySelectorAll("button").forEach((b) => (b.disabled = true));
    try {
      message.textContent = (await task()) || "";
    } catch (err) {
      message.className = "error";
      message.textContent = String(err);
    } finally {
      document.querySelectorAll("button").forEach((b) => (b.disabled = false));
    }
  }
  async function render() {
    const accounts = Object.entries(await invoke("list_accounts"));
    $("profiles").hidden = !accounts.length;
    $("list").replaceChildren();
    for (const [id, name] of accounts) {
      const row = document.createElement("div");
      const use = document.createElement("button"),
        remove = document.createElement("button");
      use.textContent = name + " · " + id;
      use.onclick = () => work(() => invoke("use_account", { id }));
      remove.textContent = "Remove";
      remove.onclick = () => {
        if (
          confirm("Remove this token and clear this device’s Canvas session?")
        )
          work(async () => {
            await invoke("remove_account", { id });
            await render();
            return "Account removed.";
          });
      };
      row.append(use, remove);
      $("list").append(row);
    }
  }
  $("continue").onclick = () =>
    work(() => invoke("start_sso", { fresh: false }));
  $("sso").onclick = () => work(() => invoke("start_sso", { fresh: true }));
  document.querySelector("form").onsubmit = (e) => {
    e.preventDefault();
    const token = $("token").value;
    $("token").value = "";
    work(async () => {
      await invoke("add_account", { token });
      $("add").open = false;
      await render();
      return "Verified. Select your saved account to sign in.";
    });
  };
  work(async () => {
    if (location.hash === "#manage" || !(await invoke("resume_session")))
      await render();
  });
}
