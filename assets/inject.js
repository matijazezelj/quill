(() => {
  const send = (msg) => window.ipc.postMessage(JSON.stringify(msg));

  const scroll = (y) => () => window.scrollBy({ top: y(), behavior: "instant" });
  const scrollTo = (y) => () => window.scrollTo({ top: y(), behavior: "instant" });
  const halfPage = () => window.innerHeight / 2;

  // A string value is a command for Rust; a function runs in the page.
  const bindings = {
    o: { cmd: "open_cmdline", new_tab: false, prefill: false },
    O: { cmd: "open_cmdline", new_tab: true, prefill: false },
    go: { cmd: "open_cmdline", new_tab: false, prefill: true },
    J: { cmd: "next_tab" },
    K: { cmd: "prev_tab" },
    gt: { cmd: "next_tab" },
    x: { cmd: "close_tab" },
    X: { cmd: "reopen_tab" },
    H: { cmd: "back" },
    L: { cmd: "forward" },
    r: { cmd: "reload" },
    yy: { cmd: "yank_url" },
    j: scroll(() => 60),
    k: scroll(() => -60),
    d: scroll(halfPage),
    u: scroll(() => -halfPage()),
    gg: scrollTo(() => 0),
    G: scrollTo(() => document.documentElement.scrollHeight),
  };

  const NON_TEXT_INPUTS = new Set([
    "button", "checkbox", "color", "file", "hidden", "image", "radio", "range", "reset", "submit",
  ]);

  const deepActiveElement = () => {
    let el = document.activeElement;
    while (el && el.shadowRoot && el.shadowRoot.activeElement) {
      el = el.shadowRoot.activeElement;
    }
    return el;
  };

  const isEditable = (el) => {
    if (!el) return false;
    if (el.tagName === "INPUT") return !NON_TEXT_INPUTS.has((el.type || "").toLowerCase());
    return el.tagName === "TEXTAREA" || el.tagName === "SELECT" || el.isContentEditable;
  };

  let mode = "normal";
  const setMode = (next) => {
    if (next === mode) return;
    mode = next;
    send({ cmd: "mode", mode });
  };
  const syncMode = () => setMode(isEditable(deepActiveElement()) ? "insert" : "normal");

  window.addEventListener("focusin", syncMode, true);
  // focusout fires before the next element gets focus.
  window.addEventListener("focusout", () => setTimeout(syncMode, 0), true);
  window.addEventListener("focus", () => send({ cmd: "mode", mode }));

  let pending = "";
  let timer = null;

  window.addEventListener(
    "keydown",
    (e) => {
      const active = deepActiveElement();
      if (isEditable(active)) {
        if (e.key === "Escape") {
          e.preventDefault();
          e.stopImmediatePropagation();
          active.blur();
          setMode("normal");
        } else {
          setMode("insert");
        }
        return;
      }
      setMode("normal");
      if (e.metaKey || e.ctrlKey || e.altKey || e.isComposing) return;
      if (e.key.length !== 1) {
        if (e.key === "Escape") pending = "";
        return;
      }
      clearTimeout(timer);
      const seq = pending + e.key;
      pending = "";
      const isPrefix = Object.keys(bindings).some((k) => k.length > seq.length && k.startsWith(seq));
      const action = bindings[seq];
      if (!action && !isPrefix) return;
      e.preventDefault();
      e.stopImmediatePropagation();
      if (typeof action === "function") {
        action();
      } else if (action) {
        send(action);
      } else {
        pending = seq;
        timer = setTimeout(() => (pending = ""), 1000);
      }
    },
    true,
  );
})();
