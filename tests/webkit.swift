// Run from the repository root with swift tests/webkit.swift.
import WebKit

func asset(_ name: String) throws -> String {
    try String(contentsOfFile: "assets/" + name, encoding: .utf8)
}

let app = NSApplication.shared
let config = WKWebViewConfiguration()
config.websiteDataStore = .nonPersistent()
config.mediaTypesRequiringUserActionForPlayback = []
let view = WKWebView(frame: NSRect(x: 0, y: 0, width: 640, height: 480), configuration: config)
let window = NSWindow(contentRect: view.frame, styleMask: .borderless, backing: .buffered, defer: false)
window.contentView = view
window.orderFront(nil)

let test = """
const messages = [];
const location = { hostname: "www.twitch.tv" };
window.webkit = { messageHandlers: { quill: { postMessage: s => messages.push(JSON.parse(s)) } } };
const quillActions = \(try asset("actions.json"));
\(try asset("pip.js"))
\(try asset("inject.js"))
function check(ok, label) { if (!ok) throw Error(label); }
document.body.innerHTML = '<video muted controls></video><p>nee<b>dl<i>e</i></b> needle</p><p>nee</p><p>dle</p><p>nee<br>dle</p><p hidden>needle</p>';
const video = document.querySelector("video");
const canvas = document.createElement("canvas");
const ctx = canvas.getContext("2d");
video.srcObject = canvas.captureStream();
const timer = setInterval(() => ctx.fillRect(0,0,10,10), 50);
await video.play();
check(messages.some(m => m.cmd === "video_playing" && m.playing), "playing");
quillPip("enter");
check(video.matches(":popover-open") && !video.controls, "enter");
quillPip("toggle");
check(video.paused, "pause");
quillPip("toggle");
check(!video.paused, "resume");
quillPip("leave");
check(!video.paused && video.controls && !video.hasAttribute("popover"), "return");
quillPip("enter");
quillPip("close");
check(video.paused && !document.querySelector(":popover-open"), "dismiss");
await video.play();
quillPip("enter");
document.body.dataset.aPlayerType = "clips-viewing";
const playback = document.createElement("button");
playback.dataset.aTarget = "clip-feed-playback-button";
document.body.append(playback);
let clicks = 0;
playback.onclick = () => { clicks++; video.paused ? video.play() : video.pause(); };
quillPip("toggle");
check(clicks === 1 && video.paused, "Twitch clip pause");
quillPip("toggle");
check(clicks === 2 && !video.paused, "Twitch clip resume");
quillPip("close");
check(clicks === 3 && video.paused, "Twitch clip dismiss");
await video.play();
quillPip("enter");
video.remove();
await Promise.resolve();
check(messages.at(-1).cmd === "pip_ended", "removed player");
quillPip("leave");
clearInterval(timer);
quillFind("needle", true);
const hits = [...CSS.highlights.get("quill-find")];
check(hits.length === 2 && hits.every(r => r.toString() === "needle"), "inline find: " + hits);
check(hits[0].startContainer !== hits[0].endContainer, "split range");
quillFind("Needle", true);
check(messages.at(-1).total === 0, "smartcase");
document.body.innerHTML = "<p>A  <em>B</em> C</p>" + "x".repeat(1001);
quillFind("a b c", true);
check(messages.at(-1).total === 1, "whitespace");
quillFind("x", true);
check(messages.at(-1).total === 1000 && messages.at(-1).capped, "match cap");
"""
view.callAsyncJavaScript(test, arguments: [:], in: nil, in: .defaultClient) { result in
    if case .failure(let error) = result {
        print(error as NSError)
        exit(1)
    }
    print("WebKit checks passed")
    exit(0)
}
DispatchQueue.main.asyncAfter(deadline: .now() + 20) { fatalError("WebKit timeout") }
app.run()
