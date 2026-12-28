(() => {
  // Finds the page's icon and posts it to Rust as a small PNG. Runs in
  // quill's isolated world, main frame only. The page's own process loads and
  // decodes it, so content blocking, certificate checks and a private tab's
  // storage apply as they do to the page, and quill itself never opens an image
  // from a site. An icon on another site is asked for without its cookies, and
  // can only be read if that site allows it (CORS).
  if (!/^https?:$/.test(location.protocol)) return;
  const SIZE = 32;
  const MAX_BYTES = 256 * 1024;
  // Each way: a small file can hold a picture that takes gigabytes once decoded.
  const MAX_SIDE = 1024;
  // In one ICO.
  const MAX_PICTURES = 32;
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

  // The sizes in a picture's header, before anything decodes it: one, or an ICO's
  // several. Throws for other formats, and reading past the end throws too.
  const sizes = (bytes) => {
    const view = new DataView(bytes);
    const u8 = (at) => view.getUint8(at);
    const u16 = (at) => view.getUint16(at, true);
    const u24 = (at) => u16(at) | (u8(at + 2) << 16);
    const text = (at, length) => String.fromCharCode(...new Uint8Array(bytes, at, length));
    const png = (at) => [view.getUint32(at + 16), view.getUint32(at + 20)];
    const isPng = (at) => text(at, 8) === "\x89PNG\r\n\x1a\n" && text(at + 12, 4) === "IHDR";
    // A bitmap's own header. In an ICO its height counts the mask as well.
    const dib = (at, share) => {
      if (u8(at) === 12) return [u16(at + 4), u16(at + 6) / share];
      return [Math.abs(view.getInt32(at + 4, true)), Math.abs(view.getInt32(at + 8, true)) / share];
    };
    if (isPng(0)) return [png(0)];
    if (text(0, 2) === "BM") return [dib(14, 1)];
    if (text(0, 4) === "GIF8") {
      // Decoders make room for a first frame that's larger than the picture.
      const table = (flags) => (flags & 0x80 ? 3 << ((flags & 7) + 1) : 0);
      let at = 13 + table(u8(10));
      while (u8(at) === 0x21) {
        // Decoders take these to have their fixed length, whatever they say.
        const length = { 0x01: 12, 0xf9: 4, 0xff: 11, 0xfe: u8(at + 2) }[u8(at + 1)];
        if (u8(at + 2) !== length) throw new Error("odd extension");
        at += 2;
        while (u8(at)) at += u8(at) + 1;
        at += 1;
      }
      if (u8(at) !== 0x2c) throw new Error("no frame");
      return [[u16(6), u16(8)], [u16(at + 1) + u16(at + 5), u16(at + 3) + u16(at + 7)]];
    }
    if (text(0, 2) === "\xff\xd8") {
      const found = [];
      for (let at = 2; ; ) {
        if (u8(at) !== 0xff) throw new Error("no marker");
        const marker = u8(at + 1);
        if (marker === 0xff) { at += 1; continue; }
        if (marker === 0xda) break;
        // These have no length to go by, and no place before the picture.
        if (marker < 0xc0 || (marker >= 0xd0 && marker <= 0xd9)) throw new Error("odd marker");
        if (marker >= 0xc0 && marker <= 0xcf && ![0xc4, 0xc8, 0xcc].includes(marker)) {
          found.push([view.getUint16(at + 7), view.getUint16(at + 5)]);
        }
        at += 2 + view.getUint16(at + 2);
      }
      if (found.length !== 1) throw new Error("not one frame");
      return found;
    }
    if (text(0, 4) === "RIFF" && text(8, 4) === "WEBP") {
      const kind = text(12, 4);
      if (kind === "VP8X") return [[u24(24) + 1, u24(27) + 1]];
      if (kind === "VP8 ") return [[u16(26) & 0x3fff, u16(28) & 0x3fff]];
      const packed = view.getUint32(21, true);
      if (kind === "VP8L") return [[(packed & 0x3fff) + 1, ((packed >> 14) & 0x3fff) + 1]];
    }
    if (u16(0) === 0 && [1, 2].includes(u16(2)) && u16(4)) {
      return Array.from({ length: u16(4) }, (_, i) => {
        const at = view.getUint32(6 + i * 16 + 12, true);
        return isPng(at) ? png(at) : dib(at, 2);
      });
    }
    throw new Error("unknown format");
  };

  const draw = async (blob) => {
    const all = sizes(await blob.arrayBuffer());
    if (!all.length || all.length > MAX_PICTURES || !all.flat().every((side) => side >= 1 && side <= MAX_SIDE)) {
      throw new Error("size");
    }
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
