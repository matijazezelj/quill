(() => {
  const handler = window.webkit.messageHandlers.quill;
  const send = (cmd, extra) => handler.postMessage(JSON.stringify({ cmd, ...extra }));
  let playing = null;
  let floating = null;
  const track = (video) => {
    if (playing === video) return;
    playing = video;
    send("video_playing", { playing: !!video });
  };
  document.addEventListener("playing", ({ target }) => {
    if (target === floating?.video) {
      track(target);
      floating.update();
    } else if (target instanceof HTMLVideoElement && target.videoWidth && !target.paused &&
               !target.hasAttribute("popover") && !(target.loop && target.muted)) {
      track(target);
    }
  }, true);
  const stopped = ({ target }) => {
    if (playing === target) track(null);
    if (floating?.video === target) floating.update();
  };
  document.addEventListener("pause", stopped, true);
  document.addEventListener("ended", (e) => {
    stopped(e);
    if (floating?.video === e.target) send("pip_ended");
  }, true);

  const leave = () => {
    if (!floating) return;
    const { video, panel, style, observer, nativeControls } = floating;
    floating = null;
    observer.disconnect();
    panel.remove();
    style.remove();
    video.removeAttribute("popover");
    video.controls = nativeControls;
  };

  function enter(video) {
    if (!video?.isConnected || video.paused || video.ended || !video.showPopover ||
        video.hasAttribute("popover") || !video.getClientRects().length) {
      track(null);
      send("pip_ended");
      return;
    }
    // Top-layer popovers escape clipped or transformed players without
    // moving the video node, which would interrupt some media streams.
    const style = document.createElement("style");
    const panel = document.createElement("div");
    const shadow = panel.attachShadow({ mode: "closed" });
    const button = (label, cmd, path) => {
      const b = document.createElement("button");
      b.title = label;
      b.setAttribute("aria-label", label);
      const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
      svg.setAttribute("viewBox", "0 0 24 24");
      svg.setAttribute("width", "20");
      const icon = document.createElementNS(svg.namespaceURI, "path");
      icon.setAttribute("d", path);
      icon.setAttribute("fill", "currentColor");
      svg.append(icon);
      b.append(svg);
      b.onmousedown = (e) => e.preventDefault();
      b.onclick = (e) => {
        if (e.isTrusted) send(cmd);
      };
      return b;
    };
    const css = document.createElement("style");
    css.textContent = `
      :host { all:initial!important; display:flex!important; position:fixed!important;
        inset:0!important; width:100vw!important; height:100vh!important;
        box-sizing:border-box!important; padding:12px!important; margin:0!important;
        background:transparent!important; cursor:default!important; }
      section { display:flex; flex:1; align-items:flex-end; gap:8px;
        opacity:0; transition:opacity 140ms; }
      :host(:hover) section, section.paused, section:focus-within { opacity:1; }
      button { appearance:none; padding:0; display:grid; place-items:center;
        border:1px solid #ffffff3d; border-radius:50%; width:36px; height:36px;
        color:white; background:#10141cd9; cursor:pointer; box-shadow:0 2px 6px #0004; }
      button:hover { background:#344059; }
      button:last-child { align-self:flex-start; margin-left:auto; }
    `;
    const controls = document.createElement("section");
    const update = () => {
      controls.classList.toggle("paused", video.paused);
      controls.replaceChildren(
        button(video.paused ? "Play (SPC k)" : "Pause (SPC k)", "pip_toggle",
          video.paused ? "M6 3L21 12L6 21Z" : "M6 4H10V20H6ZM14 4H18V20H14Z"),
        button("Return to tab (SPC i)", "pip_return", "M4 4H10V6H6V10H4ZM14 4H20V10H18V6H14ZM4 14H6V18H10V20H4ZM18 14H20V20H14V18H18Z"),
        button("Dismiss (SPC d)", "pip_close", "M5 6.4L6.4 5L12 10.6L17.6 5L19 6.4L13.4 12L19 17.6L17.6 19L12 13.4L6.4 19L5 17.6L10.6 12Z")
      );
    };
    update();
    shadow.append(css, controls);
    panel.addEventListener("mousedown", (e) => e.preventDefault());
    panel.addEventListener("wheel", (e) => e.preventDefault(), { passive: false });
    const observer = new MutationObserver(() => {
      if (!video.isConnected || !panel.isConnected) {
        observer.disconnect();
        if (playing === video) track(null);
        send("pip_ended");
      }
    });
    floating = { video, panel, style, observer, update, nativeControls: video.controls };
    style.textContent = `
      video[popover]:popover-open {
        position:fixed!important; inset:0!important; margin:0!important; padding:0!important;
        width:100vw!important; height:100vh!important; max-width:none!important;
        max-height:none!important; transform:none!important; border:0!important;
        object-fit:contain!important; background:black!important; pointer-events:none!important;
      }`;
    try {
      document.documentElement.append(style, panel);
      video.controls = false;
      video.popover = panel.popover = "manual";
      video.showPopover();
      panel.showPopover();
      observer.observe(document.documentElement, { childList:true, subtree:true });
    } catch {
      leave();
      send("pip_ended");
    }
  }

  window.quillPip = (action) => {
    if (action === "enter") return enter(playing);
    if (!floating) return;
    const { video } = floating;
    // Twitch's clip feed immediately reverses pause() unless its own
    // playback state changes too.
    const clip = location.hostname === "www.twitch.tv" &&
      video.closest('[data-a-player-type="clips-viewing"]');
    const buttons = clip && document.querySelectorAll('button[data-a-target="clip-feed-playback-button"]');
    const button = buttons?.length === 1 && buttons[0];
    if (action === "toggle" || (action === "close" && !video.paused)) {
      if (button) button.click();
      else if (video.paused) video.play().catch(() => send("pip_return"));
      else video.pause();
    }
    if (action !== "toggle") leave();
  };
  window.addEventListener("pagehide", () => { track(null); leave(); });
})();
