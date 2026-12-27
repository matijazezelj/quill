(() => {
  // macOS only: finds the page's icon and posts it to Rust as a small PNG. Runs in
  // quill's isolated world, main frame only. The page's own process loads and
  // decodes it, so content blocking, certificate checks and a private tab's
  // storage apply as they do to the page, and quill itself never opens an image
  // from a site. An icon on another site is asked for without its cookies, and
  // can only be read if that site allows it (CORS).
  if (!/^https?:$/.test(location.protocol)) return;
  const SIZE = 32;
  const MAX_BYTES = 256 * 1024;
  const MAX_TRIES = 4;
  const TIMEOUT_MS = 10000;
  const handler = window.webkit.messageHandlers.quillIcon;
  let sent, looked, run = 0;

  const post = (icon) => {
    sent = icon;
    handler.postMessage(JSON.stringify({ cmd: "icon", origin: self.origin, icon }));
  };

  // Best first: the smallest that's large enough, then the largest.
  const candidates = () => {
    const found = [];
    for (const link of document.querySelectorAll("link[rel~=icon i][href]")) {
      if (/svg/i.test(link.type) || /\.svg([?#]|$)/i.test(link.href)) continue;
      if (link.media && !matchMedia(link.media).matches) continue;
      if (!/^(https?|data):/i.test(link.href)) continue;
      const size = Math.max(0, ...(link.getAttribute("sizes") || "").split(/\s+/).map((s) => parseInt(s, 10) || 0));
      found.push({ url: link.href, rank: size >= SIZE ? size : 1e6 - size });
    }
    found.sort((a, b) => a.rank - b.rank);
    const urls = found.slice(0, MAX_TRIES - 1).map((f) => f.url);
    return [...new Set([...urls, new URL("/favicon.ico", location.origin).href])];
  };

  const read = async (url, signal) => {
    const response = await fetch(url, { signal, credentials: "same-origin" });
    if (!response.ok || !response.body) throw new Error("no icon");
    if (/svg|html/i.test(response.headers.get("content-type") || "")) throw new Error("not a picture");
    const reader = response.body.getReader();
    const parts = [];
    let length = 0;
    for (;;) {
      const { done, value } = await reader.read();
      if (done) break;
      length += value.length;
      if (length > MAX_BYTES) {
        reader.cancel().catch(() => {});
        throw new Error("too large");
      }
      parts.push(value);
    }
    return new Blob(parts);
  };

  const draw = async (blob) => {
    const image = await createImageBitmap(blob);
    const canvas = document.createElement("canvas");
    canvas.width = canvas.height = SIZE;
    const scale = Math.min(SIZE / image.width, SIZE / image.height);
    const [width, height] = [image.width * scale, image.height * scale];
    const context = canvas.getContext("2d");
    context.imageSmoothingQuality = "high";
    context.drawImage(image, (SIZE - width) / 2, (SIZE - height) / 2, width, height);
    image.close();
    return canvas.toDataURL("image/png");
  };

  const look = async () => {
    const urls = candidates();
    if (urls.join("\n") === looked) return;
    looked = urls.join("\n");
    const mine = ++run;
    let icon = "";
    for (const url of urls) {
      const abort = new AbortController();
      const timer = setTimeout(() => abort.abort(), TIMEOUT_MS);
      try {
        icon = await draw(await read(url, abort.signal));
        break;
      } catch {
        // The next one, then.
      } finally {
        clearTimeout(timer);
      }
    }
    if (mine === run && icon !== sent) post(icon);
  };

  let started = false;
  const start = () => {
    if (started) return;
    started = true;
    look();
    // Pages change their icon to show unread messages and the like.
    let timer = null;
    const later = () => { timer ??= setTimeout(() => { timer = null; look(); }, 1000); };
    if (document.head) {
      new MutationObserver(later).observe(document.head, { childList: true, subtree: true, attributes: true, attributeFilter: ["href", "rel"] });
    }
  };
  if (document.readyState === "complete") start();
  else {
    window.addEventListener("load", start, { once: true });
    setTimeout(start, 5000);
  }
  // Back and forward can bring a page back as it was.
  window.addEventListener("pageshow", (e) => { if (e.persisted && sent !== undefined) post(sent); });
})();
