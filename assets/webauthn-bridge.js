(() => {
  // Runs in quill's isolated world, main frame only, when passkeys or security keys are on:
  // carries requests from webauthn.js to Rust and the answers back. The page
  // writes the request, but the origin sent with it is read here.
  const handler = window.webkit.messageHandlers.quill;
  // Answers what it's sent, with a request's result as JSON.
  const requests = window.webkit.messageHandlers.quillKey;
  const MAX_MESSAGE_BYTES = 16 * 1024;
  const text = (value) => (typeof value === "string" ? value.slice(0, 64) : "");
  // Once a request ended without an answer, the tab can't ask again until the
  // user does something in it. Rust keeps track, as a reload would start afresh
  // here, and is told of the first thing the user does after each request.
  // navigator.userActivation won't do: WebKit counts scripts quill runs as the
  // user's doing.
  let told = false;
  const userActed = () => {
    if (told) return;
    told = true;
    handler.postMessage(JSON.stringify({ cmd: "webauthn_user" }));
  };
  for (const type of ["keydown", "mousedown", "touchstart"]) {
    window.addEventListener(type, (e) => { if (e.isTrusted) userActed(); }, { capture: true, passive: true });
  }
  // Back and forward can bring a page back as it was.
  window.addEventListener("pageshow", () => { told = false; });

  // A link hint counts too: inject.js keeps its keys from these listeners, and
  // the click it makes isn't trusted.
  window.quillUserActed = userActed;

  const answer = (id, reply) => {
    told = false;
    document.dispatchEvent(new CustomEvent("quill-key-reply", { detail: JSON.stringify({ id, ...reply }) }));
  };
  const refusal = { error: "NotAllowedError" };

  document.addEventListener("quill-key-request", async (e) => {
    let asked;
    try {
      asked = JSON.parse(e.detail);
    } catch {
      return;
    }
    const id = text(asked?.id);
    const msg = JSON.stringify({ cmd: "webauthn", id, origin: self.origin, ceremony: asked.ceremony ?? null });
    if (new TextEncoder().encode(msg).length > MAX_MESSAGE_BYTES) return answer(id, refusal);
    told = false;
    let reply = refusal;
    try {
      reply = JSON.parse(await requests.postMessage(msg));
    } catch {
      // Nobody answered.
    }
    answer(id, reply);
  });
  document.addEventListener("quill-key-abort", (e) => {
    handler.postMessage(JSON.stringify({ cmd: "webauthn_abort", id: text(e.detail) }));
  });
})();
