(() => {
  // Runs in quill's isolated content world: page scripts can't see this code
  // or the handler. The handler reference is taken before any page script runs.
  const handler = window.webkit.messageHandlers.quill;
  const send = (msg) => handler.postMessage(JSON.stringify(msg));

  const scroll = (y) => () => window.scrollBy({ top: y(), behavior: "instant" });
  const scrollTo = (y) => () => window.scrollTo({ top: y(), behavior: "instant" });
  const halfPage = () => window.innerHeight / 2;

  const openCmd = { cmd: "open_cmdline", new_tab: false, prefill: false };
  const tabOpenCmd = { cmd: "open_cmdline", new_tab: true, prefill: false };
  const editUrlCmd = { cmd: "open_cmdline", new_tab: false, prefill: true };
  const hint = (background) => () => startHints(background);

  // key sequence -> [description, action]. An object action is a command for
  // Rust; a function runs in the page. " " is the leader (Space).
  const bindings = {
    o: ["open", openCmd],
    O: ["tab open", tabOpenCmd],
    go: ["edit URL", editUrlCmd],
    J: ["next tab", { cmd: "next_tab" }],
    K: ["previous tab", { cmd: "prev_tab" }],
    gt: ["next tab", { cmd: "next_tab" }],
    x: ["close tab", { cmd: "close_tab" }],
    X: ["reopen closed tab", { cmd: "reopen_tab" }],
    H: ["back", { cmd: "back" }],
    L: ["forward", { cmd: "forward" }],
    r: ["reload", { cmd: "reload" }],
    yy: ["copy URL", { cmd: "yank_url" }],
    j: ["scroll down", scroll(() => 60)],
    k: ["scroll up", scroll(() => -60)],
    d: ["half page down", scroll(halfPage)],
    u: ["half page up", scroll(() => -halfPage())],
    gg: ["top", scrollTo(() => 0)],
    G: ["bottom", scrollTo(() => document.documentElement.scrollHeight)],
    f: ["hint: click", hint(false)],
    F: ["hint: background tab", hint(true)],

    " o": ["open", openCmd],
    " O": ["tab open", tabOpenCmd],
    " e": ["edit URL", editUrlCmd],
    " t": ["next tab", { cmd: "next_tab" }],
    " T": ["previous tab", { cmd: "prev_tab" }],
    " x": ["close tab", { cmd: "close_tab" }],
    " u": ["reopen closed tab", { cmd: "reopen_tab" }],
    " h": ["back", { cmd: "back" }],
    " l": ["forward", { cmd: "forward" }],
    " r": ["reload", { cmd: "reload" }],
    " y": ["copy URL", { cmd: "yank_url" }],
    " b": ["toggle blocking for site", { cmd: "toggle_blocking" }],
    " f": ["hint: click", hint(false)],
    " F": ["hint: background tab", hint(true)],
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

  // ---- Hints ----

  const HINT_CHARS = "asdfghjkl";
  const CLICKABLE = "a[href], button, input, [role=button], [onclick], summary, label";

  const collect = (root, selector, out) => {
    root.querySelectorAll(selector).forEach((el) => out.push(el));
    root.querySelectorAll("*").forEach((el) => {
      if (el.shadowRoot) collect(el.shadowRoot, selector, out);
    });
    return out;
  };

  const visibleRect = (el) => {
    const rect = Array.from(el.getClientRects()).find((r) => r.width > 0 && r.height > 0);
    if (!rect) return null;
    if (rect.bottom < 0 || rect.right < 0 || rect.top > window.innerHeight || rect.left > window.innerWidth) {
      return null;
    }
    if (getComputedStyle(el).visibility === "hidden") return null;
    // Skip elements covered by something else (modals, sticky headers).
    const x = Math.min(Math.max(rect.left + rect.width / 2, 0), window.innerWidth - 1);
    const y = Math.min(Math.max(rect.top + rect.height / 2, 0), window.innerHeight - 1);
    const hit = el.getRootNode().elementFromPoint(x, y);
    if (hit && !el.contains(hit) && !hit.contains(el)) return null;
    return rect;
  };

  // Equal-length labels are prefix-free, so a full label is always a unique match.
  const makeLabels = (count) => {
    let length = 1;
    while (HINT_CHARS.length ** length < count) length++;
    return Array.from({ length: count }, (_, i) => {
      let label = "";
      for (let n = i, k = 0; k < length; k++, n = Math.floor(n / HINT_CHARS.length)) {
        label = HINT_CHARS[n % HINT_CHARS.length] + label;
      }
      return label;
    });
  };

  let hints = null;

  const stopHints = () => {
    if (!hints) return;
    hints.host.remove();
    hints = null;
  };

  const startHints = (background) => {
    stopHints();
    const selector = background ? "a[href]" : CLICKABLE;
    const targets = [];
    for (const el of new Set(collect(document, selector, []))) {
      const rect = visibleRect(el);
      if (rect) targets.push({ el, rect });
    }
    if (targets.length === 0) return;

    const host = document.createElement("div");
    host.style.cssText = "position:fixed;inset:0;pointer-events:none;z-index:2147483647;";
    const shadow = host.attachShadow({ mode: "closed" });
    const style = document.createElement("style");
    style.textContent = `
      .hint { position: fixed; padding: 0 3px; border-radius: 3px;
        background: #ffd84d; color: #000; border: 1px solid #c9a400;
        font: bold 11px/14px ui-monospace, Menlo, monospace; text-transform: uppercase; }
      .typed { color: #a07800; }`;
    shadow.appendChild(style);

    const labels = makeLabels(targets.length);
    const items = targets.map(({ el, rect }, i) => {
      const node = document.createElement("span");
      node.className = "hint";
      node.style.left = `${Math.max(rect.left, 0)}px`;
      node.style.top = `${Math.max(rect.top, 0)}px`;
      node.textContent = labels[i];
      shadow.appendChild(node);
      return { el, label: labels[i], node };
    });
    document.documentElement.appendChild(host);
    hints = { host, items, typed: "", background };
  };

  const activateHint = (el, background) => {
    if (background) {
      send({ cmd: "open_background", url: el.href });
      return;
    }
    if (isEditable(el)) {
      el.focus();
    } else {
      el.click();
    }
  };

  const hintKey = (e) => {
    e.preventDefault();
    e.stopImmediatePropagation();
    if (e.key === "Escape") return stopHints();
    if (e.key === "Backspace") {
      hints.typed = hints.typed.slice(0, -1);
    } else if (e.key.length === 1 && HINT_CHARS.includes(e.key.toLowerCase())) {
      hints.typed += e.key.toLowerCase();
    } else {
      return;
    }
    const { typed, items, background } = hints;
    const matches = items.filter((h) => h.label.startsWith(typed));
    if (matches.length === 0) {
      hints.typed = typed.slice(0, -1);
      return;
    }
    if (matches.length === 1 && matches[0].label === typed) {
      stopHints();
      activateHint(matches[0].el, background);
      return;
    }
    for (const h of items) {
      const match = h.label.startsWith(typed);
      h.node.style.display = match ? "" : "none";
      if (match) {
        h.node.innerHTML = "";
        const done = document.createElement("span");
        done.className = "typed";
        done.textContent = typed;
        h.node.append(done, h.label.slice(typed.length));
      }
    }
  };

  window.addEventListener("scroll", stopHints);
  window.addEventListener("resize", stopHints);

  // ---- Key popup (which-key) ----

  const POPUP_DELAY_MS = 500;
  let popup = null;

  const keyName = (key) => (key === " " ? "SPC" : key);

  const hidePopup = () => {
    if (popup) popup.remove();
    popup = null;
  };

  const showPopup = (prefix) => {
    hidePopup();
    const next = Object.entries(bindings).filter(([k]) => k.length > prefix.length && k.startsWith(prefix));
    const host = document.createElement("div");
    host.style.cssText = "position:fixed;right:12px;bottom:12px;z-index:2147483647;pointer-events:none;";
    const shadow = host.attachShadow({ mode: "closed" });
    const style = document.createElement("style");
    style.textContent = `
      .box { background: #1e1e1e; color: #e6e6e6; border: 1px solid #444; border-radius: 6px;
        padding: 8px 12px; font: 13px/20px ui-monospace, Menlo, monospace;
        box-shadow: 0 4px 16px rgba(0,0,0,.4); }
      .title { color: #9a9a9a; margin-bottom: 4px; }
      .key { color: #7fb4ff; display: inline-block; min-width: 3ch; }`;
    const box = document.createElement("div");
    box.className = "box";
    const title = document.createElement("div");
    title.className = "title";
    title.textContent = keyName(prefix);
    box.appendChild(title);
    for (const [keys, [desc]] of next) {
      const row = document.createElement("div");
      const key = document.createElement("span");
      key.className = "key";
      key.textContent = keyName(keys.slice(prefix.length, prefix.length + 1));
      row.append(key, ` ${desc}`);
      box.appendChild(row);
    }
    shadow.append(style, box);
    document.documentElement.appendChild(host);
    popup = host;
  };

  // ---- Keys ----

  let pending = "";
  let timer = null;

  const resetPending = () => {
    clearTimeout(timer);
    pending = "";
    hidePopup();
  };

  window.addEventListener(
    "keydown",
    (e) => {
      // Synthetic events dispatched by page scripts are not keypresses.
      if (!e.isTrusted) return;
      if (hints) return hintKey(e);
      const active = deepActiveElement();
      if (isEditable(active)) {
        resetPending();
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
        if (e.key === "Escape" && pending) {
          e.preventDefault();
          e.stopImmediatePropagation();
          resetPending();
        }
        return;
      }
      const seq = pending + e.key;
      resetPending();
      const isPrefix = Object.keys(bindings).some((k) => k.length > seq.length && k.startsWith(seq));
      const binding = bindings[seq];
      if (!binding && !isPrefix) return;
      e.preventDefault();
      e.stopImmediatePropagation();
      if (binding) {
        const action = binding[1];
        if (typeof action === "function") action();
        else send(action);
        return;
      }
      // The popup stays open until the next key; the leader shows it at once.
      pending = seq;
      if (seq === " ") showPopup(seq);
      else timer = setTimeout(() => showPopup(seq), POPUP_DELAY_MS);
    },
    true,
  );
})();
