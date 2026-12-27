(() => {
  // Runs in quill's isolated world, main frame only, when passkeys or security keys are on:
  // carries requests from webauthn.js to Rust and the answers back. The page
  // writes the request, but the origin sent with it is read here.
  const handler = window.webkit.messageHandlers.quill;
  const MAX_MESSAGE_BYTES = 16 * 1024;
  const text = (value) => (typeof value === "string" ? value.slice(0, 64) : "");
  // Once a request was cancelled, the page can't ask again until the user does
  // something in it. navigator.userActivation won't do: WebKit counts scripts
  // quill runs, such as the answer itself, as the user's doing.
  let needsUser = false;
  for (const type of ["keydown", "mousedown", "touchstart"]) {
    window.addEventListener(type, (e) => { if (e.isTrusted) needsUser = false; }, { capture: true, passive: true });
  }

  // A link hint counts too: inject.js keeps its keys from these listeners, and
  // the click it makes isn't trusted.
  window.quillUserActed = () => { needsUser = false; };

  window.quillKeyReply = (id, reply) => {
    if (reply.cancelled) needsUser = true;
    document.dispatchEvent(new CustomEvent("quill-key-reply", { detail: JSON.stringify({ id, ...reply }) }));
  };
  const refuse = (id) => window.quillKeyReply(id, { error: "NotAllowedError" });

  document.addEventListener("quill-key-request", (e) => {
    let asked;
    try {
      asked = JSON.parse(e.detail);
    } catch {
      return;
    }
    const id = text(asked?.id);
    if (needsUser) return refuse(id);
    const msg = JSON.stringify({ cmd: "webauthn", id, origin: self.origin, ceremony: asked.ceremony ?? null });
    if (new TextEncoder().encode(msg).length > MAX_MESSAGE_BYTES) return refuse(id);
    handler.postMessage(msg);
  });
  document.addEventListener("quill-key-abort", (e) => {
    handler.postMessage(JSON.stringify({ cmd: "webauthn_abort", id: text(e.detail) }));
  });
})();
