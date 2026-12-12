(() => {
  const send = (msg) => window.ipc.postMessage(JSON.stringify(msg));

  const bindings = {
    o: { cmd: "open_cmdline", new_tab: false, prefill: false },
    O: { cmd: "open_cmdline", new_tab: true, prefill: false },
    go: { cmd: "open_cmdline", new_tab: false, prefill: true },
    J: { cmd: "next_tab" },
    K: { cmd: "prev_tab" },
    gt: { cmd: "next_tab" },
    x: { cmd: "close_tab" },
    X: { cmd: "reopen_tab" },
  };

  const deepActiveElement = () => {
    let el = document.activeElement;
    while (el && el.shadowRoot && el.shadowRoot.activeElement) {
      el = el.shadowRoot.activeElement;
    }
    return el;
  };

  const isEditable = (el) => {
    if (!el) return false;
    const tag = el.tagName;
    return tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT" || el.isContentEditable;
  };

  let pending = "";
  let timer = null;

  window.addEventListener(
    "keydown",
    (e) => {
      if (e.metaKey || e.ctrlKey || e.altKey || e.isComposing) return;
      if (isEditable(deepActiveElement())) return;
      if (e.key.length !== 1) {
        if (e.key === "Escape") pending = "";
        return;
      }
      clearTimeout(timer);
      const seq = pending + e.key;
      pending = "";
      const isPrefix = Object.keys(bindings).some((k) => k.length > seq.length && k.startsWith(seq));
      if (!bindings[seq] && !isPrefix) return;
      e.preventDefault();
      e.stopImmediatePropagation();
      if (bindings[seq]) {
        send(bindings[seq]);
      } else {
        pending = seq;
        timer = setTimeout(() => (pending = ""), 1000);
      }
    },
    true,
  );
})();
