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
    f: () => startHints(false),
    F: () => startHints(true),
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

  // ---- Keys ----

  let pending = "";
  let timer = null;

  window.addEventListener(
    "keydown",
    (e) => {
      if (hints) return hintKey(e);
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
