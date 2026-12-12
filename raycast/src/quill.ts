import { createConnection } from "node:net";
import { homedir } from "node:os";
import { join } from "node:path";

const SOCKET = join(homedir(), "Library", "Application Support", "quill", "ctl.sock");
const TIMEOUT_MS = 2000;

export class NotRunningError extends Error {
  constructor() {
    super("quill isn't running");
  }
}

export type Tab = { id: number; title: string; url: string; active: boolean };
export type HistoryEntry = { url: string; title: string; visited_at: number };

let nextId = 1;

/** Sends one request over quill's control socket and returns its `data`. */
export function request<T>(cmd: string, params: Record<string, unknown> = {}): Promise<T> {
  const id = nextId++;
  return new Promise((resolve, reject) => {
    const socket = createConnection(SOCKET);
    let buffer = "";
    const fail = (error: Error) => {
      socket.destroy();
      reject(error);
    };
    socket.setTimeout(TIMEOUT_MS, () => fail(new Error("quill didn't answer in time")));
    socket.on("error", (error: NodeJS.ErrnoException) =>
      fail(error.code === "ENOENT" || error.code === "ECONNREFUSED" ? new NotRunningError() : error),
    );
    socket.on("connect", () => socket.write(JSON.stringify({ ...params, id, cmd }) + "\n"));
    socket.on("data", (chunk) => {
      buffer += chunk.toString("utf8");
      const end = buffer.indexOf("\n");
      if (end < 0) return;
      socket.end();
      try {
        const response = JSON.parse(buffer.slice(0, end));
        if (response.id !== id) return reject(new Error("quill answered a different request"));
        if (response.ok) resolve(response.data as T);
        else reject(new Error(response.error));
      } catch {
        reject(new Error("quill sent an unreadable response"));
      }
    });
  });
}

/** Opens `url` (or searches for it) and brings that tab to the front. */
export async function openAndFocus(url: string, newTab: boolean): Promise<void> {
  const { id } = await request<{ id: number }>("open", { url, new_tab: newTab });
  await request("focus_tab", { tab: id });
}
