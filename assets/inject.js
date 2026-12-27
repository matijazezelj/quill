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
  // action: "click", "background" (open in a background tab) or "copy" (copy the link).
  const hint = (action) => () => startHints(action);

  // What each action in assets/actions.json does: an object is a command for
  // Rust, a function runs in the page.
  const run = {
    open: openCmd,
    tab_open: tabOpenCmd,
    edit_url: editUrlCmd,
    private_tab: { cmd: "open_private" },
    palette: { cmd: "open_palette" },
    tabs: { cmd: "open_tabs" },
    all_tabs: { cmd: "all_tabs" },
    pin_tab: { cmd: "pin_tab" },
    mute_tab: { cmd: "mute_tab" },
    move_left: { cmd: "move_left" },
    move_right: { cmd: "move_right" },
    session_move: { cmd: "session_move" },
    session_delete: { cmd: "session_delete" },
    reload_config: { cmd: "reload_config" },
    duplicate_tab: { cmd: "duplicate_tab" },
    yank_markdown: { cmd: "yank_markdown" },
    sessions: { cmd: "sessions" },
    session_new: { cmd: "session_new" },
    session_last: { cmd: "session_last" },
    session_rename: { cmd: "session_rename" },
    session_color: { cmd: "session_color" },
    pip_return: { cmd: "pip_return" },
    pip_toggle: { cmd: "pip_toggle" },
    pip_close: { cmd: "pip_close" },
    next_tab: { cmd: "next_tab" },
    prev_tab: { cmd: "prev_tab" },
    last_tab: { cmd: "last_tab" },
    close_tab: { cmd: "close_tab" },
    reopen_tab: { cmd: "reopen_tab" },
    back: { cmd: "back" },
    forward: { cmd: "forward" },
    reload: { cmd: "reload" },
    bookmark: { cmd: "bookmark" },
    bookmarks: { cmd: "open_bookmarks" },
    unbookmark: { cmd: "unbookmark" },
    open_elsewhere: { cmd: "open_elsewhere" },
    zoom_in: { cmd: "zoom", step: "in" },
    zoom_out: { cmd: "zoom", step: "out" },
    zoom_reset: { cmd: "zoom", step: "reset" },
    yank_url: { cmd: "yank_url" },
    copy_popup: () => copyPopup(),
    hint_copy: hint("copy"),
    show_headers: { cmd: "show_headers" },
    show_redirects: { cmd: "show_redirects" },
    show_timings: () => showTimings(),
    pin_timings: { cmd: "pin_timings" },
    show_usage: { cmd: "show_usage" },
    show_certificate: { cmd: "show_certificate" },
    scroll_down: scroll(() => 60),
    scroll_up: scroll(() => -60),
    half_down: scroll(halfPage),
    half_up: scroll(() => -halfPage()),
    top: scrollTo(() => 0),
    bottom: scrollTo(() => document.documentElement.scrollHeight),
    hint_click: hint("click"),
    hint_background: hint("background"),
    find: { cmd: "open_find" },
    find_next: () => findStep(1),
    find_prev: () => findStep(-1),
    toggle_blocking: { cmd: "toggle_blocking" },
    version: () => showPopup(`quill ${quillVersion}`, []),
    help: () => showHelp(),
  };

  const act = (action) => (typeof action === "function" ? action() : send(action));

  // key sequence -> [description, action], from quillActions (assets/actions.json,
  // which the command palette lists too). " " is the leader (Space).
  const bindings = {};
  for (const { id, desc, keys } of quillActions) {
    for (const k of keys) bindings[k] = [desc, run[id]];
  }

  // SPC 1 … SPC 9.
  for (let n = 1; n <= 9; n++) bindings[` ${n}`] = ["go to tab <num>", { cmd: "go_to_tab", number: n }];

  // Called by quill (in this world only) with the action picked in the command palette.
  window.quillRun = (id) => {
    if (Object.hasOwn(run, id)) act(run[id]);
  };

  const NON_TEXT_INPUTS = new Set([
    "button", "checkbox", "color", "file", "hidden", "image", "radio", "range", "reset", "submit",
  ]);

  // null for a cross-origin frame (contentDocument is null or throws).
  const frameDocument = (el) => {
    if (!el || (el.tagName !== "IFRAME" && el.tagName !== "FRAME")) return null;
    try {
      return el.contentDocument;
    } catch {
      return null;
    }
  };

  // Follows focus through shadow roots and same-origin frames.
  const deepActiveElement = () => {
    let el = document.activeElement;
    for (;;) {
      if (el && el.shadowRoot && el.shadowRoot.activeElement) {
        el = el.shadowRoot.activeElement;
      } else if (frameDocument(el) && frameDocument(el).activeElement) {
        el = frameDocument(el).activeElement;
      } else {
        return el;
      }
    }
  };

  const isFrame = (el) => !!el && (el.tagName === "IFRAME" || el.tagName === "FRAME");

  const isEditable = (el) => {
    if (!el) return false;
    if (el.tagName === "INPUT") return !NON_TEXT_INPUTS.has((el.type || "").toLowerCase());
    return el.tagName === "TEXTAREA" || el.tagName === "SELECT" || el.isContentEditable;
  };

  // A constructed sheet, not a <style> element: a page's CSP (style-src)
  // blocks inline <style> even in quill's world, but not adopted sheets.
  const sheet = (css) => {
    const s = new CSSStyleSheet();
    s.replaceSync(css);
    return s;
  };

  let mode = "normal";
  const setMode = (next) => {
    if (next === mode) return;
    mode = next;
    send({ cmd: "mode", mode });
  };
  const syncMode = () => {
    const el = deepActiveElement();
    setMode(isEditable(el) ? "insert" : isFrame(el) ? "iframe" : "normal");
  };

  // Key events in a frame go to that frame's window only. inject.js runs in
  // the main frame alone, so same-origin frames get its listeners when focus
  // enters them. Hooks are per document, so one that navigates is hooked
  // again when its new document loads (load events of frames are captured;
  // they don't reach the window).
  const hooked = new WeakSet();
  const hookFocusedFrames = () => {
    let el = document.activeElement;
    for (;;) {
      if (el && el.shadowRoot && el.shadowRoot.activeElement) {
        el = el.shadowRoot.activeElement;
        continue;
      }
      const doc = frameDocument(el);
      if (!doc || !doc.defaultView) return;
      if (!hooked.has(doc)) {
        hooked.add(doc);
        listen(doc.defaultView);
      }
      el = doc.activeElement;
    }
  };
  // Focus moving into a frame blurs the window it leaves.
  const rehook = () =>
    setTimeout(() => {
      hookFocusedFrames();
      syncMode();
    }, 0);
  // The page gets a key's keypress and keyup only if it got its keydown. Some
  // pages act on keyup (YouTube's Space plays and pauses; Space clicks a
  // focused button on keyup), and a key quill took, or one pressed before a
  // tab switch or in the command line, must not reach them half-way.
  const passed = new Set();
  let tookKey = false;
  const consume = (e) => {
    e.preventDefault();
    e.stopImmediatePropagation();
    tookKey = true;
  };
  const onKeyDown = (e) => {
    tookKey = false;
    onKey(e);
    if (!e.isTrusted) return;
    if (tookKey) passed.delete(e.code);
    else passed.add(e.code);
  };
  const onKeyRest = (e) => {
    if (!e.isTrusted) return;
    if (passed.has(e.code)) {
      if (e.type === "keyup") passed.delete(e.code);
      return;
    }
    e.preventDefault();
    e.stopImmediatePropagation();
  };

  const listen = (win) => {
    win.addEventListener("keydown", onKeyDown, true);
    win.addEventListener("keypress", onKeyRest, true);
    win.addEventListener("keyup", onKeyRest, true);
    win.addEventListener("focusin", syncMode, true);
    // focusout fires before the next element gets focus.
    win.addEventListener("focusout", () => setTimeout(syncMode, 0), true);
    win.addEventListener("blur", rehook);
    win.document.addEventListener("load", (e) => isFrame(e.target) && rehook(), true);
  };

  const reportMode = () => {
    syncMode();
    send({ cmd: "mode", mode });
  };
  window.addEventListener("focus", reportMode);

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

  const intersect = (a, b) => {
    const left = Math.max(a.left, b.left);
    const top = Math.max(a.top, b.top);
    const right = Math.min(a.right, b.right);
    const bottom = Math.min(a.bottom, b.bottom);
    return right > left && bottom > top ? { left, top, right, bottom } : null;
  };

  // A frame's document and how to place it in the top viewport: (dx, dy) is
  // its viewport's offset, clip the part of the top viewport it shows, and
  // shown(x, y) whether a point of it (in its own coordinates) isn't covered
  // in any ancestor document.
  const topFrame = () => ({
    doc: document,
    win: window,
    dx: 0,
    dy: 0,
    clip: { left: 0, top: 0, right: window.innerWidth, bottom: window.innerHeight },
    shown: () => true,
  });

  // Same-origin iframes only: the isolated world can read their DOM but has
  // no script in them, so they are walked from here.
  const childFrames = (frame) => {
    const out = [];
    for (const el of collect(frame.doc, "iframe, frame", [])) {
      let doc;
      try {
        doc = el.contentDocument;
      } catch {
        continue;
      }
      const win = el.contentWindow;
      if (!doc || !win || frame.win.getComputedStyle(el).visibility === "hidden") continue;
      const r = el.getBoundingClientRect();
      const style = frame.win.getComputedStyle(el);
      // The frame's viewport is the iframe's content box.
      const x = r.left + el.clientLeft + parseFloat(style.paddingLeft);
      const y = r.top + el.clientTop + parseFloat(style.paddingTop);
      const clip = intersect(frame.clip, {
        left: x + frame.dx,
        top: y + frame.dy,
        right: x + frame.dx + win.innerWidth,
        bottom: y + frame.dy + win.innerHeight,
      });
      if (!clip) continue;
      const root = el.getRootNode();
      const child = {
        doc,
        win,
        dx: x + frame.dx,
        dy: y + frame.dy,
        clip,
        shown: (px, py) => root.elementFromPoint(px + x, py + y) === el && frame.shown(px + x, py + y),
      };
      out.push(child, ...childFrames(child));
    }
    return out;
  };

  // The element's rect in the top viewport, clipped to its frame, or null if
  // it can't be seen.
  const visibleRect = (el, frame) => {
    const local = Array.from(el.getClientRects()).find((r) => r.width > 0 && r.height > 0);
    if (!local) return null;
    const rect = intersect(frame.clip, {
      left: local.left + frame.dx,
      top: local.top + frame.dy,
      right: local.right + frame.dx,
      bottom: local.bottom + frame.dy,
    });
    if (!rect) return null;
    if (frame.win.getComputedStyle(el).visibility === "hidden") return null;
    // Skip elements covered by something else (modals, sticky headers).
    const x = (rect.left + rect.right) / 2 - frame.dx;
    const y = (rect.top + rect.bottom) / 2 - frame.dy;
    const hit = el.getRootNode().elementFromPoint(x, y);
    if (hit && !el.contains(hit) && !hit.contains(el)) return null;
    if (!frame.shown(x, y)) return null;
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
    for (const win of hints.frameWindows) win.removeEventListener("scroll", stopHints);
    hints = null;
  };

  const startHints = (action) => {
    stopHints();
    const selector = action === "click" ? CLICKABLE : "a[href]";
    const targets = [];
    const top = topFrame();
    const frames = [top, ...childFrames(top)];
    for (const frame of frames) {
      for (const el of new Set(collect(frame.doc, selector, []))) {
        const rect = visibleRect(el, frame);
        if (rect) targets.push({ el, rect });
      }
    }
    if (targets.length === 0) return;
    // Scrolling a frame moves its links away from their labels.
    const frameWindows = frames.slice(1).map((f) => f.win);
    for (const win of frameWindows) win.addEventListener("scroll", stopHints);

    const host = document.createElement("div");
    host.style.cssText = "position:fixed;inset:0;pointer-events:none;z-index:2147483647;";
    const shadow = host.attachShadow({ mode: "closed" });
    shadow.adoptedStyleSheets = [sheet(`
      .hint { position: fixed; padding: 0 3px; border-radius: 3px;
        background: #ffd84d; color: #000; border: 1px solid #c9a400;
        font: bold 11px/14px ui-monospace, Menlo, monospace; text-transform: uppercase; }
      .typed { color: #a07800; }`)];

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
    hints = { host, items, typed: "", action, frameWindows };
  };

  // An SVG link's href is an SVGAnimatedString, unresolved.
  const linkUrl = (el) =>
    typeof el.href === "string" ? el.href : new URL(el.href.baseVal, el.baseURI).href;

  const activateHint = (el, action) => {
    if (action === "background") {
      send({ cmd: "open_background", url: linkUrl(el) });
      return;
    }
    if (action === "copy") {
      const url = linkUrl(el);
      const { msg, cut } = copyMessage(url);
      send(msg);
      showPopup(cut ? "copied link (cut to fit)" : "copied link", [["", url]], { prefix: true });
      return;
    }
    window.quillUserActed?.();
    if (isEditable(el)) {
      el.focus();
    } else if (el.click) {
      el.click();
    } else {
      // SVG elements have no click().
      const view = el.ownerDocument.defaultView;
      el.dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true, composed: true, view }));
    }
  };

  const hintKey = (e) => {
    consume(e);
    if (e.key === "Escape") return stopHints();
    if (e.key === "Backspace") {
      hints.typed = hints.typed.slice(0, -1);
    } else if (e.key.length === 1 && HINT_CHARS.includes(e.key.toLowerCase())) {
      hints.typed += e.key.toLowerCase();
    } else {
      return;
    }
    const { typed, items, action } = hints;
    const matches = items.filter((h) => h.label.startsWith(typed));
    if (matches.length === 0) {
      hints.typed = typed.slice(0, -1);
      return;
    }
    if (matches.length === 1 && matches[0].label === typed) {
      stopHints();
      activateHint(matches[0].el, action);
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

  const seqName = (keys) => {
    if (!keys.startsWith(" ")) return keys;
    return keys.length === 3 ? `SPC ${keys[1]} ${keys[2]}` : `SPC ${keyName(keys.slice(1))}`;
  };

  // Text of the last popup `yp` can copy. Key-prefix popups don't count: the
  // `y` of `yp` itself would show one.
  let copyable = "";
  // Rust drops a page message longer than this many UTF-8 bytes: MAX_IPC_LEN in src/main.rs.
  const MAX_MESSAGE_BYTES = 16 * 1024;
  const messageBytes = (msg) => new TextEncoder().encode(JSON.stringify(msg)).length;

  // The longest start of text whose copy_text message still fits, and how many
  // characters it keeps. Cut by code point so an emoji isn't split in half.
  const copyMessage = (text) => {
    const chars = [...text];
    const msg = (n) => ({ cmd: "copy_text", text: chars.slice(0, n).join("") });
    let lo = 0, hi = chars.length;
    while (lo < hi) {
      const mid = Math.ceil((lo + hi) / 2);
      if (messageBytes(msg(mid)) <= MAX_MESSAGE_BYTES) lo = mid;
      else hi = mid - 1;
    }
    return { msg: msg(lo), kept: lo, cut: lo < chars.length };
  };

  // rows: [keys, description] pairs.
  const showPopup = (title, rows, { prefix = false } = {}) => {
    hidePopup();
    if (!prefix) {
      const lines = rows.map(([keys, desc]) => `${keys}  ${desc}`.trim());
      copyable = [title.replace(/ \(Esc closes\)$/, ""), ...lines].join("\n");
    }
    const host = document.createElement("div");
    host.style.cssText = "position:fixed;right:12px;bottom:12px;z-index:2147483647;pointer-events:none;";
    const shadow = host.attachShadow({ mode: "closed" });
    shadow.adoptedStyleSheets = [sheet(`
      .box { background: #1e1e1e; color: #e6e6e6; border: 1px solid #444; border-radius: 6px;
        padding: 8px 12px; font: 13px/20px ui-monospace, Menlo, monospace;
        box-shadow: 0 4px 16px rgba(0,0,0,.4);
        max-width: min(760px, calc(100vw - 24px)); max-height: calc(100vh - 24px); overflow: hidden; }
      .title { color: #9a9a9a; margin-bottom: 4px; }
      .row { display: flex; gap: 1ch; overflow-wrap: anywhere; }
      .key { color: #7fb4ff; min-width: 3ch; white-space: pre; flex-shrink: 0; }`)];
    const box = document.createElement("div");
    box.className = "box";
    const head = document.createElement("div");
    head.className = "title";
    head.textContent = title;
    box.appendChild(head);
    for (const [keys, desc] of rows) {
      const row = document.createElement("div");
      row.className = "row";
      const key = document.createElement("span");
      key.className = "key";
      key.textContent = keys;
      row.append(key, desc);
      box.appendChild(row);
    }
    shadow.append(box);
    document.documentElement.appendChild(host);
    popup = host;
  };

  // Called by quill (in this world only) to say what a key just did.
  window.quillNote = (text) => showPopup(text, [], { prefix: true });

  // The popups list SPC 1 … SPC 9 once, as SPC <num>.
  const numbered = (keys) => keys.replace(/[1-9]$/, "<num>");

  const showPrefix = (prefix) => {
    const rows = new Map();
    for (const [k, [desc]] of Object.entries(bindings)) {
      if (k.length > prefix.length && k.startsWith(prefix)) {
        const key = k[prefix.length];
        rows.set(keyName(numbered(key)), prefix + key === " s" ? "sessions" : desc);
      }
    }
    const width = Math.max(...[...rows.keys()].map((k) => k.length));
    showPopup(prefix === " s" ? "SPC s · sessions" : keyName(prefix),
      [...rows].map(([k, desc]) => [k.padEnd(width), desc]), { prefix: true });
  };

  // Every binding once per action, its keys side by side ("o, SPC o").
  const showHelp = () => {
    const keysFor = new Map();
    for (const [k, [desc]] of Object.entries(bindings)) {
      if (k === "?") continue;
      const keys = keysFor.get(desc) || [];
      const name = seqName(numbered(k));
      if (!keys.includes(name)) keysFor.set(desc, [...keys, name]);
    }
    const rows = [...keysFor].map(([desc, keys]) => [keys.join(", "), desc]);
    const width = Math.max(...rows.map(([keys]) => keys.length));
    showPopup("all keys (Esc closes)", rows.map(([keys, desc]) => [keys.padEnd(width), desc]));
  };

  const copyPopup = () => {
    if (!copyable) return showPopup("nothing to copy: open a popup first (gh, gs, gr, gd, gm, SPC v, ?)", [], { prefix: true });
    const { msg, kept, cut } = copyMessage(copyable);
    send(msg);
    showPopup(cut ? `copied to clipboard (cut to ${kept} characters)` : "copied to clipboard", [], { prefix: true });
  };

  const sizeText = (bytes) =>
    bytes < 1024 ? `${bytes} B` : bytes < 1024 * 1024 ? `${Math.round(bytes / 1024)} KB` : `${(bytes / 1024 / 1024).toFixed(1)} MB`;

  // WebKit keeps this many resource entries unless the page asks for more.
  const RESOURCE_BUFFER = 250;

  // What the page fetched until its load event: the document and everything
  // that had arrived by then. `partial` when the bytes are a lower bound: a
  // cross-origin response that doesn't allow timing reports no size (nor a
  // response start), and entries past the buffer are lost. What came from the
  // cache counts as a request of no bytes.
  const loadTotals = (t) => {
    if (!(t.loadEventEnd > 0)) return null;
    const all = performance.getEntriesByType("resource");
    const fetched = all.filter((r) => r.responseEnd <= t.loadEventEnd);
    return {
      requests: fetched.length + 1,
      bytes: fetched.reduce((sum, r) => sum + r.transferSize, t.transferSize),
      partial: all.length >= RESOURCE_BUFFER || fetched.some((r) => r.responseStart === 0 && !r.name.startsWith(`${location.origin}/`)),
    };
  };

  // For the tab strip (`gD`): loadEventEnd is only set once the load handlers return.
  const sendLoadStats = () => {
    const t = performance.getEntriesByType("navigation")[0];
    const totals = t && loadTotals(t);
    if (!totals) return;
    send({ cmd: "load_stats", first_byte: t.responseStart, dom_ready: t.domContentLoadedEventEnd, load: t.loadEventEnd, ...totals });
  };
  window.addEventListener("load", () => setTimeout(sendLoadStats, 0));

  // Back and forward can bring a page back as it was, with no load event and
  // this script not run again, after Rust forgot the page's mode and timings.
  window.addEventListener("pageshow", (e) => {
    if (!e.persisted) return;
    reportMode();
    sendLoadStats();
  });

  // Navigation Timing records the page's load, not the current moment.
  const showTimings = () => {
    const title = "timings of the page load (Esc closes)";
    const t = performance.getEntriesByType("navigation")[0];
    if (!t) return showPopup(title, [["", "no timing data for this page"]]);
    const span = (a, b) => (b >= a ? `${Math.round(b - a)} ms` : "–");
    // A navigation entry starts at 0, so a timestamp is the time since the navigation began.
    const at = (v) => (v > 0 ? `${Math.round(v)} ms` : "–");
    const rows = [["until request", at(t.requestStart)]];
    // WebKit can leave dns and connect at fetchStart on https even for a new connection,
    // so "until request" is the figure that always holds the setup time.
    const split = t.domainLookupEnd > t.domainLookupStart || t.connectEnd > t.connectStart;
    if (split) {
      rows.push(["dns", span(t.domainLookupStart, t.domainLookupEnd)]);
      rows.push(["connect", span(t.connectStart, t.connectEnd)]);
      if (t.secureConnectionStart > 0) rows.push(["tls", span(t.secureConnectionStart, t.connectEnd)]);
    }
    rows.push(
      ["first byte", span(t.requestStart, t.responseStart)],
      ["download", span(t.responseStart, t.responseEnd)],
      ["dom ready", at(t.domContentLoadedEventEnd)],
      ["load", at(t.loadEventEnd)],
    );
    if (t.nextHopProtocol) rows.push(["protocol", t.nextHopProtocol]);
    if (t.transferSize > 0) rows.push(["transferred", `${sizeText(t.transferSize)} (the document)`]);
    const totals = loadTotals(t);
    if (totals) {
      rows.push(["until load", `${totals.requests} request${totals.requests === 1 ? "" : "s"}, ${sizeText(totals.bytes)}${totals.partial ? "+" : ""}`]);
      if (totals.partial) rows.push(["", "+: some responses from other sites don't report their size, or there were over 250"]);
    }
    if (!split) rows.push(["", "no dns/connect/tls: reused connection, cache, or not reported by WebKit"]);
    const width = Math.max(...rows.map(([name]) => name.length));
    showPopup(title, rows.map(([name, value]) => [name.padEnd(width), value]));
  };

  // Called by quill (in this world only) with the response `gh` asked for.
  window.quillShowHeaders = (view) => {
    if (view.note) return showPopup("headers (Esc closes)", [["", view.note]]);
    const width = Math.max(0, ...view.headers.map(([name]) => name.length));
    showPopup(
      `headers · ${view.status} (Esc closes)`,
      view.headers.map(([name, value]) => [name.padEnd(width), value]),
    );
  };

  // Called by quill (in this world only) with the memory and CPU `gm` asked for.
  window.quillShowUsage = (rows) => {
    const width = Math.max(...rows.map(([name]) => name.length));
    showPopup("memory and cpu (Esc closes)", rows.map(([name, value]) => [name.padEnd(width), value]));
  };

  // Called by quill (in this world only) with the server redirects `gr` asked for.
  window.quillShowRedirects = (view) => {
    if (view.note) return showPopup("redirects (Esc closes)", [["", view.note]]);
    const n = view.hops.length;
    if (n === 1) return showPopup("redirects (Esc closes)", [["", `no redirects: ${view.hops[0]}`]]);
    const width = String(n).length;
    showPopup(
      `${n - 1} redirect${n > 2 ? "s" : ""} (Esc closes)`,
      view.hops.map((url, i) => [String(i + 1).padStart(width), url]),
    );
  };

  // Called by quill (in this world only) with the certificate `gs` asked for.
  window.quillShowCertificate = (view) => {
    if (view.note) return showPopup("certificate (Esc closes)", [["", view.note]]);
    const day = (s) => (s == null ? "?" : new Date(s * 1000).toISOString().slice(0, 10));
    const rows = [];
    for (const [i, c] of view.certs.entries()) {
      rows.push([c.role, c.subject + (c.self_issued && c.role !== "root" ? " (self-signed)" : "")]);
      rows.push(["  valid", `${day(c.from)} → ${day(c.to)}${c.state ? `, ${c.state}` : ""}`]);
      if (i === 0 && view.names) rows.push(["  names", view.names]);
    }
    const content = { true: "all over https", false: "some over http (mixed content)" };
    rows.push(["content", content[view.secure] ?? "still loading"]);
    const width = Math.max(...rows.map(([k]) => k.length));
    showPopup(
      `certificate · ${view.host} · ${view.verdict} (Esc closes)`,
      rows.map(([k, v]) => [k.padEnd(width), v]),
    );
  };

  // ---- Find ----

  const FIND_MAX = 1000;
  // Text in these never shows on the page as it is.
  const HIDDEN_TEXT = new Set(["SCRIPT", "STYLE", "NOSCRIPT", "TEMPLATE", "TEXTAREA", "TITLE"]);
  // CSS.highlights is per document, shared with the page: quill's names keep clear of the page's own.
  const ALL = "quill-find";
  const CURRENT = "quill-find-current";
  const findSheet = sheet(`
    ::highlight(quill-find) { background: #ffd84d; color: #000; }
    ::highlight(quill-find-current) { background: #ff9632; color: #000; }`);

  // Plain text, smartcase: a query without capitals ignores case. A space
  // matches any run of whitespace, as the page's source may wrap lines there.
  // A regexp and not toLowerCase, which can change the length and shift the offsets.
  const findPattern = (query) =>
    new RegExp(
      query.replace(/[.*+?^${}()|[\]\\]/g, "\\$&").replace(/\s+/g, "\\s+"),
      query === query.toLowerCase() ? "gi" : "g",
    );

  // Keep the text offsets of each inline run so a match can start and
  // end in different nodes without changing the page's DOM.
  const search = (query) => {
    const pattern = findPattern(query);
    const ranges = [];
    let capped = false;
    let text = "";
    const parts = [];
    const flush = () => {
      let i = 0;
      for (const match of text.matchAll(pattern)) {
        const start = match.index;
        const end = start + match[0].length;
        while (parts[i].end <= start) i++;
        const first = parts[i];
        while (parts[i].end < end) i++;
        const last = parts[i];
        const range = document.createRange();
        range.setStart(first.node, start - first.start);
        range.setEnd(last.node, end - last.start);
        if (!range.getClientRects().length) continue;
        if (ranges.length === FIND_MAX) {
          capped = true;
          return;
        }
        ranges.push(range);
      }
      parts.length = 0;
      text = "";
    };
    const visit = (el) => {
      if (HIDDEN_TEXT.has(el.nodeName.toUpperCase())) return;
      const style = getComputedStyle(el);
      if (style.display === "none") return;
      const boundary = el.tagName === "BR" || !["inline", "contents"].includes(style.display);
      if (boundary && text) flush();
      for (let node = el.firstChild; node && !capped; node = node.nextSibling) {
        if (node.nodeType === Node.ELEMENT_NODE) visit(node);
        else if (node.nodeType === Node.TEXT_NODE && node.length && style.visibility === "visible") {
          parts.push({ node, start: text.length, end: text.length + node.length });
          text += node.data;
        }
      }
      if (boundary && text && !capped) flush();
    };
    if (document.body) visit(document.body);
    if (!capped) flush();
    // Start at the first match not above the viewport, so typing doesn't jump to the top.
    const index = Math.max(0, ranges.findIndex((r) => r.getBoundingClientRect().bottom > 0));
    return { query, ranges, index, capped };
  };

  // The search shown on the page, and the query n and N repeat.
  let found = null;
  let lastQuery = "";
  let findPopup = null;

  const clearFind = () => {
    CSS.highlights.delete(ALL);
    CSS.highlights.delete(CURRENT);
    found = null;
  };

  // Each scrolling box around the match, innermost first, and then the page.
  const reveal = (range) => {
    for (let el = range.startContainer.parentElement; el; el = el.parentElement) {
      const page = el === document.scrollingElement;
      if (!page && el.scrollHeight <= el.clientHeight && el.scrollWidth <= el.clientWidth) continue;
      const box = page ? { top: 0, left: 0, bottom: window.innerHeight, right: window.innerWidth } : el.getBoundingClientRect();
      const r = range.getBoundingClientRect();
      const top = r.top < box.top || r.bottom > box.bottom ? (r.top + r.bottom - box.top - box.bottom) / 2 : 0;
      const left = r.left < box.left || r.right > box.right ? (r.left + r.right - box.left - box.right) / 2 : 0;
      if (top || left) el.scrollBy({ top, left, behavior: "instant" });
    }
  };

  const showFound = (done) => {
    const { ranges, index, capped } = found;
    // A page may have replaced the document's sheets since.
    if (!document.adoptedStyleSheets.includes(findSheet)) {
      document.adoptedStyleSheets = [...document.adoptedStyleSheets, findSheet];
    }
    CSS.highlights.set(ALL, new Highlight(...ranges));
    const current = new Highlight();
    current.priority = 1;
    if (ranges.length) {
      current.add(ranges[index]);
      reveal(ranges[index]);
    }
    CSS.highlights.set(CURRENT, current);
    send({ cmd: "find_count", current: ranges.length ? index + 1 : 0, total: ranges.length, capped, done });
  };

  // Called by quill (in this world only) as the query is typed, and with
  // done when Enter is pressed.
  window.quillFind = (query, done) => {
    if (!query) return clearFind();
    if (!found || found.query !== query) found = search(query);
    if (done) lastQuery = query;
    showFound(done);
  };

  // Called by quill (in this world only) when the search is cancelled.
  window.quillFindClear = clearFind;

  // Called by quill (in this world only) with the position after Enter, n or N.
  window.quillFindShow = (label) => {
    showPopup(`/${lastQuery}  ${label}`, [], { prefix: true });
    findPopup = popup;
  };

  const findStep = (step) => {
    if (!lastQuery) return showPopup("no search on this page yet: / searches", [], { prefix: true });
    if (!found || found.query !== lastQuery) {
      found = search(lastQuery);
    } else if (found.ranges.length) {
      found.index = (found.index + step + found.ranges.length) % found.ranges.length;
    }
    showFound(true);
  };

  // ---- Keys ----

  let pending = "";
  let timer = null;

  const resetPending = () => {
    clearTimeout(timer);
    pending = "";
    hidePopup();
  };

  function onKey(e) {
    // Synthetic events dispatched by page scripts are not keypresses.
    if (!e.isTrusted) return;
    if (hints) return hintKey(e);
    const active = deepActiveElement();
    if (isEditable(active)) {
      resetPending();
      if (e.key === "Escape") {
        consume(e);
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
      if (e.key === "Escape" && (pending || popup || found?.ranges.length)) {
        consume(e);
        // Esc closes another popup first; the search's own goes with the highlights.
        if (!pending && (!popup || popup === findPopup)) clearFind();
        resetPending();
      }
      return;
    }
    const seq = pending + e.key;
    resetPending();
    const isPrefix = Object.keys(bindings).some((k) => k.length > seq.length && k.startsWith(seq));
    const binding = bindings[seq];
    if (!binding && !isPrefix) return;
    consume(e);
    if (binding) {
      act(binding[1]);
      return;
    }
    // The popup stays open until the next key; the leader shows it at once.
    pending = seq;
    if (seq.startsWith(" ")) showPrefix(seq);
    else timer = setTimeout(() => showPrefix(seq), POPUP_DELAY_MS);
  }

  listen(window);
})();

(() => {
  let muted = false;
  let changed = new WeakSet();
  const silence = (media) => {
    if (muted && media instanceof HTMLMediaElement && !media.muted) {
      changed.add(media);
      media.muted = true;
    }
  };
  const watch = new MutationObserver(records => {
    for (const record of records) {
      for (const node of record.addedNodes) {
        if (node.nodeType !== Node.ELEMENT_NODE) continue;
        silence(node);
        node.querySelectorAll("video,audio").forEach(silence);
      }
    }
  });
  window.quillMute = (value) => {
    if (muted === value) return;
    muted = value;
    if (muted) {
      watch.observe(document, { childList: true, subtree: true });
      document.querySelectorAll("video,audio").forEach(silence);
    } else {
      watch.disconnect();
      document.querySelectorAll("video,audio").forEach(media => {
        if (changed.has(media)) media.muted = false;
      });
      changed = new WeakSet();
    }
  };
  for (const event of ["play", "volumechange"]) {
    document.addEventListener(event, e => silence(e.target), true);
  }
})();
